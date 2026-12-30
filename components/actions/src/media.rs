//! `media.*`: music is handed to `playback`, which holds it from then on. No
//! window is needed, and none of these changes anything that is stored.

use synordel_action_kit::Failure;
use synordel_contracts::content::fetch;
use synordel_contracts::media::Playback;
use synordel_contracts::media::playback::{self, Now, Status, Trouble};
use synordel_contracts::storage::ObjectStore;
use synordel_contracts::storage::object_store::Access;
use synordel_rt::{Rights, Service};

use alloc::rc::Rc;

use crate::call::{Call, Done};

/// Largest file that is played.
const LARGEST: u64 = 128 << 20;
const SHARED: Rights = Rights(
    Rights::READ.0 | Rights::MAP.0 | Rights::TRANSFER.0 | Rights::INSPECT.0 | Rights::DUPLICATE.0,
);

pub struct Media {
    pub storage: Rc<Service<ObjectStore>>,
    pub playback: Service<Playback>,
}

impl Media {
    async fn player(&self, call: &Call) -> Result<playback::Client, Failure> {
        let player = self.playback.client().await;
        player.map_err(|_| Failure::failed(call.texts().media_missing()))
    }

    pub async fn invoke(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let gone = || Failure::failed(texts.media_missing());
        let player = self.player(call).await?;
        let now = player.state().await.map_err(|_| gone())?;
        match call.action.as_str() {
            "media.play" => self.play(call, &player, &now).await,
            "media.pause" if now.status == Status::Playing => {
                player.pause().await.map_err(|_| gone())?;
                Ok(Done::new(texts.media_paused(call.quote(&title(&now)))))
            }
            "media.resume" if matches!(now.status, Status::Paused | Status::Ended) => {
                player.resume().await.map_err(|_| gone())?;
                Ok(Done::new(texts.media_playing(call.quote(&title(&now)))))
            }
            "media.resume" if now.status == Status::Playing => {
                Ok(Done::new(texts.media_playing(call.quote(&title(&now)))))
            }
            _ => Ok(Done::new(texts.media_nothing())),
        }
    }

    async fn play(
        &self,
        call: &Call,
        player: &playback::Client,
        before: &Now,
    ) -> Result<Done, Failure> {
        let texts = call.texts();
        let id = call.object("object")?;
        let info = call.info(id)?;
        if !info.kind.starts_with("audio/") {
            return Err(Failure::failed(texts.media_no_music(call.name(id))));
        }
        let done = || Ok(Done::new(texts.media_playing(call.quote(&info.name))));
        // Paused at this piece: it goes on there.
        if before.object == id && matches!(before.status, Status::Paused | Status::Playing) {
            let resumed = player.resume().await;
            resumed.map_err(|_| Failure::failed(texts.media_missing()))?;
            return done();
        }
        let store = self.storage.client().await;
        let store = store.map_err(|_| Failure::failed(texts.problem_storage()))?;
        let access = Access {
            read: true,
            write: false,
            delegate: false,
        };
        let opened = store.open(id, access, &call.author).await;
        let object = opened.map_err(|error| call.failure(error))?.into_client();
        let read = fetch(&object, None, LARGEST).await;
        let (memory, length) = read.map_err(|error| call.failure(error))?;
        let data = memory.and_then(|memory| memory.duplicate(SHARED).ok());
        let Some(data) = data else {
            return Err(Failure::failed(texts.media_large(call.name(id))));
        };
        let now = player
            .load(id, &info.name, data, length, 0, true)
            .await
            .map_err(|_| Failure::failed(texts.media_missing()))?;
        if now.status != Status::Failed {
            return done();
        }
        Err(Failure::failed(match now.trouble {
            Trouble::Unsupported => texts.media_format(call.name(id)),
            Trouble::TooLarge => texts.media_large(call.name(id)),
            Trouble::NoDevice => texts.media_device().into(),
            _ => texts.media_damaged(call.name(id)),
        }))
    }
}

/// What to call the piece: its title, else the name of the object.
fn title(now: &Now) -> alloc::string::String {
    match now.title.is_empty() {
        true => now.name.clone(),
        false => now.title.clone(),
    }
}
