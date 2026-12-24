//! The driver with a simulated controller.

mod common;

use common::{Client, Device, Machine, PATIENCE, run};
use synordel_contracts::CallError;
use synordel_contracts::block::Block;
use synordel_contracts::block::block::BlockError;
use synordel_rt::exec::{Either, join_all, select};
use synordel_rt::time::{Duration, Instant, sleep, timeout};

fn refused<T>(error: BlockError) -> Result<T, CallError<BlockError>> {
    Err(CallError::Service(error))
}

fn sample(length: usize, seed: usize) -> Vec<u8> {
    (0..length)
        .map(|index| (index * 31 + index / 253 + seed * 17) as u8)
        .collect()
}

impl Client {
    async fn write(&self, lba: u64, data: &[u8]) -> Result<(), CallError<BlockError>> {
        self.buffer.write(0, data).unwrap();
        let blocks = data.len() / self.info.block_size as usize;
        self.disk.write(self.id, 0, lba, blocks as u32).await
    }

    async fn read(&self, lba: u64, length: usize) -> Result<Vec<u8>, CallError<BlockError>> {
        let blocks = length / self.info.block_size as usize;
        self.disk
            .read(self.id, 512 << 10, lba, blocks as u32)
            .await?;
        let mut data = vec![0; length];
        self.buffer.read(512 << 10, &mut data).unwrap();
        Ok(data)
    }
}

#[test]
fn moves_data() {
    for block_size in [512, 4096] {
        run(async {
            let machine = Machine::start(Device::new(block_size, 512));
            let client = machine.client().await;
            assert_eq!(client.info.model, "Model");
            assert_eq!(client.info.serial, "0815");
            assert_eq!(client.info.blocks, 512);
            assert_eq!(client.info.block_size as usize, block_size);
            assert_eq!(client.info.max_transfer, 128 << 10);
            // One, two and more pages
            for (round, length) in [4096, 8192, 12288, 65536, 128 << 10]
                .into_iter()
                .enumerate()
            {
                let data = sample(length, round);
                let lba = (round * 3) as u64;
                client.write(lba, &data).await.unwrap();
                assert_eq!(client.read(lba, length).await.unwrap(), data);
                let at = lba as usize * block_size;
                assert_eq!(machine.device.disk.borrow()[at..at + length], data);
            }
            // Not at the start of a page
            let data = sample(128 << 10, 9);
            client.buffer.write(512, &data).unwrap();
            let blocks = (data.len() / block_size) as u32;
            client
                .disk
                .write(client.id, 512, 100, blocks)
                .await
                .unwrap();
            assert_eq!(client.read(100, data.len()).await.unwrap(), data);

            assert!(machine.device.dirty.get());
            client.disk.flush().await.unwrap();
            assert!(!machine.device.dirty.get());
            assert_eq!(machine.driver.terminate().await, 0);
            assert!(machine.device.shut_down.get());
        });
    }
}

#[test]
fn refuses_nonsense() {
    run(async {
        let machine = Machine::start(Device::new(512, 512));
        let client = machine.client().await;
        let (disk, id) = (&client.disk, client.id);
        assert_eq!(
            disk.read(id, 0, 512, 1).await,
            refused(BlockError::OutOfRange)
        );
        assert_eq!(
            disk.read(id, 0, 511, 2).await,
            refused(BlockError::OutOfRange)
        );
        assert_eq!(
            disk.write(id, 0, u64::MAX, 1).await,
            refused(BlockError::OutOfRange)
        );
        assert_eq!(
            disk.read(id + 1, 0, 0, 1).await,
            refused(BlockError::BadBuffer)
        );
        assert_eq!(disk.read(id, 2, 0, 1).await, refused(BlockError::BadBuffer));
        assert_eq!(
            disk.read(id, (1 << 20) - 256, 0, 1).await,
            refused(BlockError::BadBuffer)
        );
        assert_eq!(
            disk.read(id, u64::MAX - 3, 0, 1).await,
            refused(BlockError::BadBuffer)
        );
        // More than one command can move
        assert_eq!(
            disk.read(id, 0, 0, 257).await,
            refused(BlockError::BadBuffer)
        );
        assert_eq!(disk.read(id, 0, 512, 0).await, Ok(()));
        for size in [0, 5 << 20, u64::MAX] {
            let result = disk.allocate_buffer(size).await.map(drop);
            assert_eq!(result, refused(BlockError::BadBuffer));
        }
        assert_eq!(disk.release_buffer(7).await, refused(BlockError::BadBuffer));
        // Buffers of others do not exist.
        let other = machine.driver.connect::<Block>().unwrap();
        assert_eq!(
            other.read(id, 0, 0, 1).await,
            refused(BlockError::BadBuffer)
        );
        client.write(0, &sample(512, 0)).await.unwrap();
    });
}

#[test]
fn many_at_once_in_any_order() {
    run(async {
        let machine = Machine::start(Device::new(512, 4096));
        machine.device.faults.shuffled.set(true);
        let (first, second) = (machine.client().await, machine.client().await);
        for round in 0..20 {
            let work = [&first, &second].into_iter().enumerate();
            join_all(work.map(|(who, client)| async move {
                let data = sample(256 << 10, who + round);
                client.buffer.write(0, &data).unwrap();
                let start = who as u64 * 2048;
                // 128 commands for a queue with 63 places
                let writes = (0..64u64).map(|index| {
                    let place = index * 4096;
                    client.disk.write(client.id, place, start + index * 8, 8)
                });
                for result in join_all(writes).await {
                    result.unwrap();
                }
                let reads = (0..64u64).map(|index| {
                    let place = (512 << 10) + index * 4096;
                    client.disk.read(client.id, place, start + index * 8, 8)
                });
                for result in join_all(reads).await {
                    result.unwrap();
                }
                let mut back = vec![0; data.len()];
                client.buffer.read(512 << 10, &mut back).unwrap();
                assert!(back == data);
            }))
            .await;
        }
        assert_eq!(machine.device.most.get(), 63);
        assert_eq!(machine.device.starts.get(), 1);
    });
}

#[test]
fn survives_a_device_that_does_not_answer() {
    run(async {
        let machine = Machine::impatient(Device::new(512, 512));
        let client = machine.client().await;
        machine.device.faults.ignore.set(1);
        let data = sample(4096, 1);
        client.buffer.write(0, &data).unwrap();
        // The first is lost, the others were answered or are sent again.
        let writes = (0..8).map(|index| client.disk.write(client.id, 0, index * 8, 8));
        for result in join_all(writes).await {
            result.unwrap();
        }
        assert_eq!(machine.device.starts.get(), 2);
        for index in 0..8 {
            assert_eq!(client.read(index * 8, 4096).await.unwrap(), data);
        }
        // One command that never works does not end the driver.
        machine.device.faults.ignore.set(3);
        let result = client.disk.flush().await;
        assert_eq!(result, refused(BlockError::Device));
        sleep(Duration::from_millis(50)).await;
        assert_eq!(client.read(0, 4096).await.unwrap(), data);
        assert_eq!(machine.device.starts.get(), 5);
    });
}

#[test]
fn does_not_depend_on_interrupts() {
    run(async {
        let mut device = Device::new(512, 512);
        device.vectors = 1;
        let machine = Machine::impatient(device);
        let client = machine.client().await;
        client.write(3, &sample(512, 1)).await.unwrap();
        machine.device.faults.silent.set(true);
        let start = Instant::now();
        assert_eq!(client.read(3, 512).await.unwrap(), sample(512, 1));
        assert!(start.elapsed() >= PATIENCE);
        assert_eq!(machine.device.starts.get(), 1, "no reset");
    });
}

#[test]
fn reports_errors() {
    run(async {
        let machine = Machine::start(Device::new(512, 512));
        let client = machine.client().await;
        let faults = &machine.device.faults;
        // Data transfer error, once: tried again
        faults.fail.set(Some((0x04, 1)));
        client.write(0, &sample(512, 1)).await.unwrap();
        // The same without an end
        faults.fail.set(Some((0x281, 100)));
        assert_eq!(client.read(0, 512).await, refused(BlockError::Device));
        assert_eq!(faults.fail.get(), Some((0x281, 97)));
        // "Do not retry"
        faults.fail.set(Some((0x281 | 1 << 14, 100)));
        assert_eq!(client.read(0, 512).await, refused(BlockError::Device));
        assert_eq!(faults.fail.get(), Some((0x281 | 1 << 14, 99)));
        faults.fail.set(Some((0x80 | 1 << 14, 1)));
        assert_eq!(client.read(0, 512).await, refused(BlockError::OutOfRange));
        faults.fail.set(Some((0x82, 3)));
        assert_eq!(client.read(0, 512).await, refused(BlockError::NotReady));
        // Answers nobody has asked for
        faults.confused.set(true);
        for round in 0..100 {
            client.write(9, &sample(512, round)).await.unwrap();
            assert_eq!(client.read(9, 512).await.unwrap(), sample(512, round));
        }
        assert_eq!(machine.device.starts.get(), 1);
    });
}

#[test]
fn ends_with_its_device() {
    run(async {
        let machine = Machine::impatient(Device::new(512, 512));
        let client = machine.client().await;
        machine.device.faults.ignore.set(u32::MAX);
        machine.device.faults.dead.set(true);
        assert!(client.disk.flush().await.is_err());
        assert_eq!(machine.driver.exit_code().await, 1);
        let dead = Device::new(512, 512);
        dead.faults.dead.set(true);
        assert_eq!(Machine::impatient(dead).driver.exit_code().await, 1);
    });
}

#[test]
fn cache_that_needs_no_flush() {
    run(async {
        let mut device = Device::new(512, 512);
        device.volatile_cache = false;
        let machine = Machine::start(device);
        let client = machine.client().await;
        client.write(0, &sample(512, 1)).await.unwrap();
        client.disk.flush().await.unwrap();
        assert_eq!(machine.device.flushes.get(), 0);
    });
}

#[test]
fn buffers_are_used_again() {
    run(async {
        let machine = Machine::start(Device::new(512, 512));
        machine.driver.ready().await;
        let before = machine.device.lent_bytes.get();
        for _ in 0..50 {
            let client = machine.client().await;
            let mut content = vec![1; 1 << 20];
            client.buffer.read(0, &mut content).unwrap();
            assert!(
                content.iter().all(|&byte| byte == 0),
                "data of another client"
            );
            client.write(0, &sample(64 << 10, 3)).await.unwrap();
            client.disk.release_buffer(client.id).await.unwrap();
            // Not reachable any more
            assert!(client.buffer.read(0, &mut content).is_err());
            // The next one leaves without giving anything back.
            drop(machine.client().await);
            sleep(Duration::from_millis(1)).await;
        }
        let used = machine.device.lent_bytes.get() - before;
        assert!(used <= 2 << 20, "{used} bytes");
    });
}

/// A client that writes into its buffer when the driver ends must get an error
/// from its next request, not a fault.
#[test]
fn buffers_outlive_the_driver() {
    run(async {
        let machine = Machine::start(Device::new(512, 512));
        let client = machine.client().await;
        let data = sample(4096, 1);
        client.write(0, &data).await.unwrap();
        assert_eq!(machine.driver.terminate().await, 0);
        let mut back = vec![0; data.len()];
        client.buffer.read(0, &mut back).unwrap();
        assert_eq!(back, data);
        let late = client.disk.read(client.id, 0, 0, 1).await;
        assert_eq!(late, Err(CallError::Disconnected));
    });
}

/// The device gives commands under way no order, so what a client that is gone
/// has written must be there before its successor writes.
#[test]
fn a_client_waits_for_those_that_are_gone() {
    run(async {
        let machine = Machine::start(Device::new(512, 512));
        let (first, alive) = (machine.client().await, machine.client().await);
        let faults = &machine.device.faults;
        faults.stalled.set(true);
        let (old, new) = (sample(64 << 10, 1), sample(64 << 10, 2));
        first.buffer.write(0, &old).unwrap();
        let writes = join_all((0..8).map(|_| first.disk.write(first.id, 0, 0, 128)));
        let waiting = sleep(Duration::from_millis(20));
        assert!(matches!(select(writes, waiting).await, Either::Second(())));
        drop(first);
        // Two at once, of which the first leaves again.
        let next = async {
            let gone = timeout(Duration::from_millis(50), machine.client()).await;
            assert!(gone.is_err(), "served too early");
            machine.client().await
        };
        let release = async {
            sleep(Duration::from_millis(150)).await;
            assert!(machine.device.disk.borrow().iter().all(|&byte| byte == 0));
            faults.stalled.set(false);
        };
        let (next, ()) = synordel_rt::exec::join(next, release).await;
        assert!(machine.device.disk.borrow()[..old.len()] == old);
        next.write(0, &new).await.unwrap();
        assert!(machine.device.disk.borrow()[..new.len()] == new);
        // Nobody waits for one that is still there.
        drop((alive, machine.client().await));
    });
}
