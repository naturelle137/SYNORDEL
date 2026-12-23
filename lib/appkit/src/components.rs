//! Components of the system, as console and monitor show and control them.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::components::Components;
use synordel_contracts::components::components::{ComponentError, GrantInfo, State};
use synordel_i18n::Locale;
use synordel_idl::CallError;
use synordel_rt::time::{Duration, Instant, timeout};
use synordel_ui::{Badge, Tone, badge};

use crate::link::Link;
use crate::problems::Explain;
use crate::texts::Texts;

pub fn state_name(state: State, locale: Locale) -> &'static str {
    let t = Texts::new(locale);
    match state {
        State::Stopped => t.state_stopped(),
        State::Starting => t.state_starting(),
        State::Running => t.state_running(),
        State::Restarting => t.state_restarting(),
        State::Failed => t.state_failed(),
    }
}

/// State of a component as word, shape and colour.
pub fn state_badge(state: State, locale: Locale) -> Badge {
    let (icon, tone) = match state {
        State::Stopped => ("stop", Tone::TextSecondary),
        State::Starting => ("play", Tone::AccentText),
        State::Running => ("check", Tone::Success),
        State::Restarting => ("restart", Tone::Warning),
        State::Failed => ("error", Tone::Danger),
    };
    badge(state_name(state, locale)).icon(icon).tone(tone)
}

/// What a component may access, in plain words, each sentence once. Grants
/// without a description are named.
pub fn plain_grants(grants: &[GrantInfo]) -> Vec<String> {
    let mut sentences: Vec<String> = Vec::new();
    for grant in grants {
        let sentence = match grant.description.as_str() {
            "" => &grant.name,
            description => description,
        };
        if !sentences.iter().any(|other| other == sentence) {
            sentences.push(sentence.into());
        }
    }
    sentences
}

/// What has become of a component that was ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// It is there again after this time.
    Back(Duration),
    /// It is off until somebody needs it.
    Stopped,
    /// It did not come back.
    Failed,
}

/// A component that is not back by then does not come back by itself.
const PATIENCE: Duration = Duration::from_secs(12);

/// Ends a component as if it had crashed and watches what happens then.
pub async fn end_component(
    link: &Link<Components>,
    id: &str,
) -> Result<Recovery, CallError<ComponentError>> {
    // A connection of its own: events go to only one listener of each.
    let client = link.separate().await.ok_or(CallError::Disconnected)?;
    let mut events = client.events();
    let start = Instant::now();
    client.terminate(id).await?;
    let watching = async {
        loop {
            let list = client.list().await.map_err(CallError::widen)?;
            let state = list
                .iter()
                .find(|info| info.id == id)
                .map(|info| info.state);
            match state {
                Some(State::Running) => return Ok(Recovery::Back(start.elapsed())),
                Some(State::Failed) | None => return Ok(Recovery::Failed),
                Some(State::Stopped) => return Ok(Recovery::Stopped),
                Some(State::Starting | State::Restarting) => {
                    let event = events.next().await;
                    event.ok_or(CallError::Disconnected)?;
                }
            }
        }
    };
    timeout(PATIENCE, watching)
        .await
        .unwrap_or(Ok(Recovery::Failed))
}

impl Explain for ComponentError {
    fn explain(&self, locale: Locale) -> String {
        let t = Texts::new(locale);
        match self {
            ComponentError::Unknown => t.component_error_unknown(),
            ComponentError::AlreadyRunning => t.component_error_already_running(),
            ComponentError::Failed => t.component_error_failed(),
            ComponentError::Denied => t.component_error_denied(),
        }
        .into()
    }
}
