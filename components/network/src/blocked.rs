//! Who is blocked, kept in the setting `network.blocked`: component ids
//! separated by commas.

use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::Value;
use synordel_contracts::network::ControlError;
use synordel_contracts::settings::settings;
use synordel_rt::warn;

use crate::core::Core;

pub const KEY: &str = "network.blocked";

fn parse(text: &str) -> BTreeSet<String> {
    let ids = text.split(',').map(str::trim);
    ids.filter(|id| !id.is_empty()).map(String::from).collect()
}

fn text(blocked: &BTreeSet<String>) -> Value {
    let ids: Vec<&str> = blocked.iter().map(String::as_str).collect();
    Value::Text(ids.join(","))
}

/// Takes over what is saved; false if it cannot be read.
pub async fn load(core: &Rc<Core>, settings: &settings::Client) -> bool {
    let _one = core.saving.lock().await;
    let saved = match settings.get(KEY).await {
        Ok(Value::Text(saved)) => parse(&saved),
        other => {
            warn!("cannot read {KEY}: {other:?}");
            return false;
        }
    };
    let unsaved = core.unsaved.borrow().clone();
    let all: BTreeSet<String> = saved.union(&unsaved).cloned().collect();
    core.set_blocked(all.clone());
    if !unsaved.is_empty() && settings.set(KEY, &text(&all)).await.is_ok() {
        core.unsaved.borrow_mut().clear();
    }
    true
}

/// Takes the access of `component` away or gives it back. Taking away holds at
/// once; giving back only when it is saved.
pub async fn change(core: &Rc<Core>, component: &str, blocked: bool) -> Result<(), ControlError> {
    if !core.policy.knows(component) {
        return Err(ControlError::Unknown);
    }
    let _one = core.saving.lock().await;
    let mut all = core.blocked.borrow().clone();
    match blocked {
        true => all.insert(component.into()),
        false => all.remove(component),
    };
    if blocked {
        core.set_blocked(all.clone());
    }
    let saved = match core.settings.client().await {
        Ok(settings) => settings.set(KEY, &text(&all)).await.is_ok(),
        Err(_) => false,
    };
    if !saved {
        if blocked {
            core.unsaved.borrow_mut().insert(component.into());
        }
        return Err(ControlError::Storage);
    }
    core.unsaved.borrow_mut().clear();
    core.set_blocked(all);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_and_back() {
        let blocked = parse(" time,test-reach,,time ");
        assert_eq!(text(&blocked), Value::Text("test-reach,time".into()));
        assert!(parse("").is_empty());
    }
}
