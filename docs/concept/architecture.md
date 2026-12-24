Founding architecture concept of Synordel: states the vision (target); `docs/architecture.md` and `docs/design.md` state what is binding for the implementation where they differ.

# Operating system architecture and paradigms

## Status and scope

Status markers: **fixed** = given requirement; **proposal** = architecture proposal or stated preference; **open** = to be investigated or explicitly uncertain. **Everything without a marker is proposal**, except statements about existing systems and hardware, which are background: the source calls its selection of principles "an architecture proposal, not yet a proven optimal solution". "Could" and "would" are kept where the source is tentative.

- **Fixed:** desktop operating system designed as of 2026, without any backward compatibility.
- Aim: question the basic architecture decisions of Linux, Windows and macOS instead of rebuilding those systems with better technology.
- Reason: established concepts date from single-core CPUs, scarce RAM, mechanical storage, GPUs as largely autonomous graphics devices, and a much smaller role for security.
- **Fixed:** hardware floor is Comet Lake (Intel) and AMD Ryzen. This allows planning from the start for multicore, hardware memory isolation, IOMMU, virtualization, SIMD, capable GPUs and fast storage.
- Keep three levels apart: paradigm (e.g. "Everything is a Capability", can run through the whole system), architecture decision (e.g. microkernel), implementation technique.

## 1. Resource paradigms

Candidates; not mutually exclusive, a deliberate combination is of particular interest:

| Paradigm | Idea | Precedent |
|---|---|---|
| Everything is a File | Uniform access through file interfaces | Unix |
| Everything is an Object | Resources are typed objects | Windows NT, Fuchsia |
| Everything is a Capability | Access requires an explicit permission | seL4, KeyKOS |
| Everything is a Service | Functionality is provided by defined services | Genode |
| Everything is a Message | Components communicate by messages | Mach, QNX |
| Everything is a Stream | Data is processed as continuous streams | Reactive systems |
| Everything is a Component | System consists of isolated, combinable building blocks | Genode, Fuchsia |
| Everything is a Resource | All resources are explicitly allocated and accounted | Exokernel |
| Everything is an Event | State changes raise events | Event-driven systems |
| Everything is Data | Data and structured information are central | Database-oriented systems |

### Everything is a Typed Object

- Preference: typed resource objects instead of a universal file abstraction (`read()`, `write()`, `ioctl()`). This does not require object-oriented programming in the classic C++ sense.
- Example types: MemoryObject, StorageObject, NetworkConnection, GPUContext, AudioStream, DisplaySurface, InputSession, ExecutionContext, Timer, EventChannel.
- Each type has a clearly defined interface with exactly the operations that make sense for it. A GPU context, a text document and a network connection are conceptually different; nothing forces them behind one file interface.
- Precedent: Fuchsia's Zircon kernel.

### Everything is a Capability

- Rated particularly important for this system.
- A program does not automatically hold the rights of the logged-in user. It receives explicit, system-controlled references to specific resources and only the rights assigned to it.
- Sandboxing is thereby the natural way the system works, not a protection added later.
- A capability could be copyable, transferable, time-limited, revocable or reducible in its rights; these properties would have to be part of the respective capability model.

Example, image editor:

| Resource | Right |
|---|---|
| Selected image | Read and write |
| GPU context | Graphics and compute operations |
| Memory | 4 GB resource budget |
| Own window | Draw and receive input |
| Other user documents | No access |
| Network | No access |
| Microphone and camera | No access |

### Everything is a Service

- System functions are provided by independent, isolated services with typed interfaces. Examples: Storage, Network, GPU, Authentication, Power Management Service.
- An application should not automatically find and use every service; access to services also goes through capabilities.
- Benefit: services can be developed and replaced independently and, under suitable conditions, restarted at runtime.

### Everything has an Owner

- Every resource has a clearly defined owner or responsible component; in particular memory, data buffers, GPU memory, devices, communication channels, executable components.
- Ownership and access rights are transferred explicitly instead of sharing data in an uncontrolled way.
- Can be combined with Rust's ownership model and extended to the whole system.

## 2. Kernel architecture

| Option | Characteristics | Example |
|---|---|---|
| Monolithic kernel | Many system functions share the privileged address space; short communication paths, large trusted computing base | Linux |
| Microkernel | Only elementary mechanisms in the kernel; drivers and services have separate protection domains | seL4, QNX |
| Multikernel | Cores treated like nodes of a distributed system; local state and messages replace many global data structures | Barrelfish |
| Exokernel | Kernel protects and distributes hardware resources; many abstractions left to applications or their libraries | MIT Exokernel |
| Hypervisor-first | Several hardware-virtualized security domains form one desktop | Qubes OS |

- **Proposal** (to be considered): capability-based high-performance microkernel with multikernel and exokernel elements.
- Kernel primarily responsible for: memory isolation, scheduling, IPC, interrupts, capabilities, secure allocation of physical resources.
- Inspiration, not to be adopted completely: Genode (consistently component-oriented), Barrelfish (distributed organization of multicore systems).

## 3. Performance

Performance is a system-wide property, not only CPU computing power.

### Asynchronous by Design

- Non-blocking operations are the normal case, not an additional API: submit several requests (`submit(ReadRequest)`, `submit(GPURequest)`, `submit(NetworkRequest)`), continue working independently, receive completion events.
- Applies to storage, network, graphics, audio, IPC and system services.
- Could be the native communication model of the whole system; Linux added part of it later with `io_uring`.

### Queue-based Architecture

- Modern hardware (especially NVMe, GPUs, capable network controllers) already often uses command and completion queues.
- Shared, controlled queues allow batched processing of requests.
- A largely uniform queue infrastructure could replace separate communication mechanisms per subsystem.
- Synchronous access would remain available as a convenience abstraction.

### Zero-Copy by Design

- Where possible, data is passed on by controlled memory references, not copied.
- Goal: avoid unnecessary CPU-side copies. Physically necessary transfers between RAM, VRAM and devices remain.
- Example, video playback: NVMe controller → (DMA) → compressed buffer in RAM → (buffer reference) → hardware video decoder → (hardware decoding) → decoded GPU image buffer → (GPU resource reference) → compositor → (scanout or GPU composition) → display controller.

### Locality First

- A modern PC is not a fully homogeneous machine despite cache-coherent shared memory.
- Consider: private and shared CPU caches; AMD CCX and CCD topologies; Intel P and E cores; SMT siblings; NUMA and differing memory latencies; local GPU memory and shared RAM; PCIe topology.
- Scheduler and memory management should jointly try to keep data and the threads working on it close together.

### Latency First instead of Throughput First

- Maximum throughput is not the only relevant measure for a desktop. Example: the mouse stays smooth while a game runs, files are unpacked and an update installs in the background.
- Plan from the start:
  - deadline-based scheduling for time-critical tasks
  - reserved resource budgets for audio and desktop
  - priority inheritance across IPC boundaries
  - controlled preemption
  - consideration of GPU load and GPU deadlines
  - measurement of worst-case and percentile latencies, not only averages

## 4. Security

### Isolation by Default

Not only applications but also parts of the operating system are isolated from each other by default. A fault in an image decoder, for example, must not automatically compromise the system or other applications.

| Component | Own protection domain |
|---|---|
| Applications | Yes |
| Browser tabs | As needed |
| GPU drivers | Yes |
| Network drivers | Yes |
| USB drivers | Yes |
| File system services | Yes |
| Network protocol stack | Yes |
| Font parsers | Yes |
| Image and video decoders | Yes |
| Audio processing | Yes |

### No Ambient Authority

- No implicit rights from the identity of a program or user alone.
- An administrator does not automatically start all programs with administrative rights.
- Specifically granted administrative capabilities would replace the universal root account.

### Memory Safety by Construction

- Memory safety should be an architecture requirement, not a voluntary quality standard.
- Rust considered as the primary systems language, plus as little assembler as possible and carefully encapsulated `unsafe` code.
- Additionally: W^X; guard pages; ASLR; SMEP and SMAP; IOMMU-backed DMA isolation; control-flow integrity; CET on supported processors; explicit control of shared memory regions.
- Formal verification of particularly security-critical kernel mechanisms would be useful. seL4 shows this is practicable in principle for real kernels; the scope of verification depends on the target architecture.

### Assume Breach

- Assume that every larger software component can be compromised at some point.
- Besides preventing an attack, design for how much damage a successful attack can cause.
- Precedent: Qubes OS with virtualization domains. A new native system could reach comparable compartmentalization with finer and potentially more resource-saving protection domains.

## 5. Data and storage

### Everything is a Data Object

- Hierarchical file paths need not be the basic identification of data. A document could be an independent persistent object with: object ID, data type, display name, content, metadata, versions, relations, access rights, integrity information.
- An object can belong to several projects, categories and virtual folders at once without duplication.
- The classic folder structure would be one possible view, no longer necessarily the fundamental organization.

### Content-addressed Storage

- Immutable data blocks are identified by their cryptographic hash.
- Enables: automatic deduplication, integrity checking, efficient snapshots, sharing of identical program parts, versioning, efficient incremental backups.
- Mutable data objects can point to new immutable content blocks each time.

### Everything is Versioned

- File versioning is a function of the operating system, not of individual applications.
- A data object can keep earlier versions and alternative editing branches.
- The system could keep a configurable version history for documents, configurations and other data objects.

### Everything is Transactional

- Related changes are atomic: a transaction completes fully or the previous state remains.
- Examples: program installation, system update, change of system settings, update of several related data objects, change of access rights.

### Orthogonal Persistence – Everything can be Persistent

- Described as a particularly radical idea: remove the strict separation between volatile program objects and permanently stored data. Objects can in principle be persistent regardless of their lifetime.
- Program state could be reconstructible after a restart without every application implementing its own complex storage logic.
- Limit: do not apply it wholesale to all RAM or to arbitrary running processes. Persistent state brings considerable challenges in consistency, software updates and security.

## 6. Applications

### Application as a Component Graph

- An application is not necessarily a process or an executable file but a graph of connected components.
- Its components can have different rights, resource budgets and protection domains.
- Example, image editor: user interface connects to document model (→ storage service), image processing (→ GPU service) and import/export (→ codec sandbox).
- Not every component needs its own process; actual isolation follows security requirements and performance.

### Contract-based Communication

- All public interfaces are described formally and machine-readably.
- An interface definition language (IDL) defines, for example: data types, operations, error states, transferable capabilities, ownership and lifetime rules, interface versions.
- Compilers or code generators produce the communication interfaces from it.
- Precedent: Microsoft's research system Singularity (contract-based communication, manifest-based applications).

### Declarative Applications

- An application describes what it needs instead of setting itself up in the system.
- No installation scripts making arbitrary system changes, no global library directories, no self-registration of autostart services.

Hypothetical manifest:

```yaml
application:
  name: ImageStudio

components:
  - user_interface
  - image_processor
  - import_export

capabilities:
  documents: user_selected
  graphics: accelerated
  network: none
  microphone: none
  camera: none

resources:
  memory: elastic
  scheduling: interactive
  gpu: shared

lifecycle:
  suspendable: true
  state_checkpoint: supported
```

## 7. Graphics and desktop

### Compositor First

- The desktop compositor is a fundamental part of the system from the beginning.
- Applications have no direct access to the screen or to other applications' windows. They receive their own surfaces and supply the compositor with graphics buffers, scene graphs or suitable rendering results.
- The compositor controls presentation, input focus, window management, HDR, color management, variable refresh rates and multi-monitor operation.

### GPU as a First-Class Processor

- The GPU should be treated as a regular computing resource, not merely a peripheral for graphics output.
- Common resource management (scheduling, memory, priorities, isolation) covers CPU (threads), GPU (compute / 3D) and media (encode / decode).
- Includes GPU memory management, compute jobs, dependencies between CPU and GPU jobs, prioritization, hardware decoders and cooperation of several GPUs.
- In the longer term NPUs could be integrated into this resource model.

### User Intent is Authority

User interactions can directly serve as the basis for specific access rights. Many classic permission dialogs could thereby be avoided without reducing security.

| User action | Resulting right |
|---|---|
| Select a document in the file dialog | Access to this document |
| Pass a file by drag and drop | Access to the passed object |
| Focus a window | Receive the associated keyboard input |
| Start screen sharing | Access to selected screen content |
| Paste from the clipboard | Access to the selected content |
| Activate the camera | Access to a camera session |

### Document-centric instead of Application-centric

- The basic operating concept could start from the data object and the desired activity instead of opening an application first and then a document.
- Example: an image directly offers actions such as view, edit, convert, print or analyze; the system connects the action with suitable components.
- Applications would continue to exist but would not necessarily be the central organizational unit of the desktop.

## 8. Operation and maintenance

### Immutable System

- The installed operating system and executable program parts are immutable in regular operation. Only data and state intended for it are mutable.

### Declarative System State

- The whole system configuration describes a defined target state, from which follow the installed components, the running services and the rights they hold.

### Atomic Updates and Rollback

- Updates do not change the running system step by step; they provide a new, complete system generation.
- Example: generation 41 runs and works; generation 42 is installed and checked; the switch and the rollback are atomic; persistent user data is shown separately from both generations.
- Precedent: NixOS shows essential advantages of immutable software parts and atomic updates.

### Crash-only and Self-healing

- Individual system components are built so that after a fault they can be terminated, restarted and, as far as possible automatically, returned to a consistent state.
- A crashed audio driver should not crash the system. A crashed graphics service should be recoverable under suitable hardware and software conditions.

## 9. Consequences of the hardware floor

The CPU floor is fixed (Comet Lake, AMD Ryzen); requirement levels below as the source states them.

| Technology | Architecture decision |
|---|---|
| x86-64 | Mandatory |
| x86-64-v3 | CPU baseline |
| 32-bit applications | Not planned |
| 32-bit kernel | Not planned |
| Legacy BIOS | Not supported |
| UEFI | Mandatory |
| ACPI | Mandatory |
| APIC | Mandatory |
| PCIe | Native device architecture |
| AVX2, BMI2, FMA | Integral part of the CPU baseline |
| NX, SMEP, SMAP | Mandatory protection mechanisms |
| Intel VT-d / AMD-Vi | Prerequisite for secure DMA isolation |
| Intel VT-x / AMD-V | Hardware virtualization |
| TPM 2.0 | For hardware-backed security functions |
| AVX-512 | Optional |
| CET | Optional, depending on the processor |
| 5-level paging | Optional |
| NVMe | Primary storage path |
| SATA/AHCI | Supplementary |
| USB xHCI | Primary USB controller |

- The x86-64-v3 baseline would partly cover earlier processors automatically without a separate code path. AVX2 and further corresponding instructions are available from the first Zen generation.
- IOMMU, TPM and some virtualization functions depend on platform and firmware too, not only on the processor model.
- GPU drivers will be one of the largest practical challenges. NVIDIA provides open Linux kernel module code from Turing on, but it still needs matching firmware and further driver components. An entirely own architecture therefore means considerable porting or new development effort.
- Legacy of x86 hardware and firmware cannot be eliminated completely, even without support for historical software ABIs.

## 10. Preferred overall design

Logical target architecture (**proposal**, "could look as follows"), top to bottom. The actual communication paths form a controlled component graph, not a strictly linear layered architecture.

| Level | Content |
|---|---|
| Application level | Native apps |
| Desktop, compositor, user intent | Native UI and component framework |
| Isolated system services | Storage, Network, Graphics, Audio, Security, Lifecycle |
| Capability IPC and shared queues | Typed, asynchronous communication |
| Isolated userspace drivers | GPU, NVMe, USB, network |
| Capability microkernel | Memory, scheduling, IPC, IRQ, isolation |
| Hardware | x86-64-v3, GPU, RAM, IOMMU, PCIe |

The 20 fundamental design principles, meant as a starting point for a "technical constitution" (**proposal**; numbering as in the source, which states no ranking):

| No. | Paradigm | Goal |
|---|---|---|
| 1 | Everything is a Typed Object | Unambiguous resource abstractions |
| 2 | Everything is a Capability | Explicit access rights |
| 3 | Everything has an Owner | Controlled resource responsibility |
| 4 | No Ambient Authority | No implicit rights |
| 5 | Isolation by Default | Minimal spread of damage |
| 6 | Memory Safety by Construction | Memory safety |
| 7 | Component First | Modularity |
| 8 | Contract-based IPC | Defined interfaces |
| 9 | Asynchronous by Design | Concurrency |
| 10 | Queue-based Processing | Efficient communication |
| 11 | Zero-Copy by Design | Minimal data transfers |
| 12 | Locality First | Cache and topology optimization |
| 13 | Latency First | Responsiveness |
| 14 | GPU as a First-Class Processor | Heterogeneous computing |
| 15 | User Intent is Authority | Secure, intuitive operation |
| 16 | Data Object First | Flexible data organization |
| 17 | Everything is Transactional | Consistency |
| 18 | Immutable System | System integrity |
| 19 | Declarative System State | Reproducibility |
| 20 | Crash Containment and Recovery | Resilience |

- **Open:** the actual performance cost must be investigated, in particular of microkernel IPC, fine-grained isolation, capability revocation and persistent object management.
- Overarching paradigm (**proposal**, verbatim): **Everything is an explicitly authorized, typed, owned and isolated resource.** It could be as fundamental for this system as "Everything is a File" is for Unix, but oriented toward modern hardware, concurrency and security instead of primarily unifying input and output operations.
