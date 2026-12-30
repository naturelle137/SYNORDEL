//! The piece that `playback` has, for the bar.

use alloc::rc::Rc;
use alloc::string::String;

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::media::playback::{Client, Event, Now, Status};

use crate::shell::Shell;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Music {
    pub object: ObjectId,
    /// Its title, else the name of the object.
    pub title: String,
    pub playing: bool,
}

/// What the bar shows of it: a piece that plays or is paused.
pub fn shown(now: &Now) -> Option<Music> {
    let playing = match now.status {
        Status::Playing => true,
        Status::Paused => false,
        Status::Empty | Status::Ended | Status::Failed => return None,
    };
    let title = match now.title.is_empty() {
        true => now.name.clone(),
        false => now.title.clone(),
    };
    Some(Music {
        object: now.object,
        title,
        playing,
    })
}

impl Shell {
    /// Told four times a second while it plays; the bar is drawn again only
    /// for what it shows.
    fn music(self: &Rc<Self>, music: Option<Music>) {
        if self.state.borrow().music != music {
            self.change(|state| state.music = music);
        }
    }

    pub(crate) async fn follow_music(self: Rc<Self>) {
        let playback = self.links.playback.clone();
        playback
            .serve(|playback: Client| {
                let shell = self.clone();
                async move {
                    let mut events = playback.events();
                    shell.music(None);
                    let Ok(now) = playback.state().await else {
                        return;
                    };
                    shell.music(shown(&now));
                    while let Some(Event::Changed { now }) = events.next().await {
                        shell.music(shown(&now));
                    }
                }
            })
            .await;
    }

    pub(crate) fn toggle_music(self: &Rc<Self>) {
        let Some(playing) = self
            .state
            .borrow()
            .music
            .as_ref()
            .map(|music| music.playing)
        else {
            return;
        };
        self.spawn(move |shell| async move {
            let toggle = |playback: Client| async move {
                match playing {
                    true => playback.pause().await,
                    false => playback.resume().await,
                }
            };
            if shell.links.playback.call(toggle).await.is_err() {
                shell.problem(shell.texts().problem_gone());
            }
        });
    }

    /// The window of the piece that is heard.
    pub(crate) fn show_music(self: &Rc<Self>) {
        let Some(object) = self.state.borrow().music.as_ref().map(|music| music.object) else {
            return;
        };
        self.spawn(move |shell| async move {
            let store = shell.links.storage.client().await;
            let Some(store) = store else { return };
            match store.info(object).await {
                Ok(info) => shell.open_object(&info),
                Err(_) => shell.problem(shell.texts().problem_gone()),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_shows_what_plays_or_waits() {
        let mut now = Now {
            status: Status::Playing,
            trouble: Default::default(),
            object: ObjectId::default(),
            name: "a.wav".into(),
            title: String::new(),
            artist: String::new(),
            position: 0,
            frames: 1,
        };
        assert_eq!(
            shown(&now).map(|m| (m.title, m.playing)),
            Some(("a.wav".into(), true))
        );
        now.title = "Abendlied".into();
        now.status = Status::Paused;
        assert_eq!(
            shown(&now).map(|m| (m.title, m.playing)),
            Some(("Abendlied".into(), false))
        );
        for status in [Status::Empty, Status::Ended, Status::Failed] {
            now.status = status;
            assert_eq!(shown(&now), None);
        }
    }
}
