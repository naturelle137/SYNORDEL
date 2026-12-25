//! Volume as the mixer says it, the media keys, and the system sounds.

use alloc::rc::Rc;

use synordel_appkit::contracts::audio::audio_control::{Client as Loudness, Event, State};
use synordel_appkit::contracts::audio::{Audio, AudioControl, Sound};

use crate::shell::Shell;

/// Percent for one press of a volume key.
pub const VOLUME_STEP: i32 = 5;

impl Shell {
    pub(crate) async fn follow_loudness(self: Rc<Self>) {
        let loudness = self.links.loudness.clone();
        loudness
            .serve(|loudness: Loudness| {
                let shell = self.clone();
                async move {
                    let mut events = loudness.events();
                    let Ok(state) = loudness.state().await else {
                        return;
                    };
                    shell.change(|all| all.sound = Some(state));
                    while let Some(Event::Changed { state }) = events.next().await {
                        shell.change(|all| all.sound = Some(state));
                    }
                }
            })
            .await;
    }

    /// Shown at once; the mixer says the same a moment later.
    fn loudness(self: &Rc<Self>, change: impl FnOnce(&mut State)) {
        self.change(|state| {
            if let Some(sound) = &mut state.sound {
                change(sound);
            }
        });
    }

    pub fn set_volume(self: &Rc<Self>, volume: u32) {
        let volume = volume.min(100);
        let muted = self.state.borrow().sound.as_ref().is_some_and(|s| s.muted);
        self.loudness(|sound| {
            sound.volume = volume;
            sound.muted = false;
        });
        self.spawn(|shell| async move {
            let set = |loudness: <AudioControl as synordel_idl::Contract>::Client| async move {
                loudness.set_volume(volume).await?;
                if muted {
                    loudness.set_muted(false).await?;
                }
                Ok::<_, synordel_idl::CallError>(())
            };
            if shell.links.loudness.call(set).await.is_err() {
                shell.problem(shell.texts().problem_gone());
            }
        });
    }

    pub fn set_muted(self: &Rc<Self>, muted: bool) {
        self.loudness(|sound| sound.muted = muted);
        self.spawn(|shell| async move {
            let set = |loudness: <AudioControl as synordel_idl::Contract>::Client| async move {
                loudness.set_muted(muted).await
            };
            if shell.links.loudness.call(set).await.is_err() {
                shell.problem(shell.texts().problem_gone());
            }
        });
    }

    /// A press of a volume key, which also shows where the volume is. Louder
    /// and quieter end the silence.
    pub(crate) fn turn_volume(self: &Rc<Self>, step: i32) {
        let sound = self.state.borrow().sound.clone();
        if let Some(sound) = sound.filter(|sound| sound.device) {
            let volume = sound.volume.saturating_add_signed(step).min(100);
            self.set_volume(volume);
        }
        self.change(|state| state.volume_shown += 1);
    }

    pub(crate) fn toggle_mute(self: &Rc<Self>) {
        let sound = self.state.borrow().sound.clone();
        if let Some(sound) = sound.filter(|sound| sound.device) {
            self.set_muted(!sound.muted);
        }
        self.change(|state| state.volume_shown += 1);
    }

    /// Plays a system sound, if the user wants them.
    pub(crate) fn chime(self: &Rc<Self>, sound: Sound) {
        if !self.state.borrow().preferences.system_sounds {
            return;
        }
        self.spawn(|shell| async move {
            let play = |audio: <Audio as synordel_idl::Contract>::Client| async move {
                audio.chime(sound).await
            };
            // Without a device there is nothing to tell anybody.
            let _ = shell.links.audio.call(play).await;
        });
    }
}
