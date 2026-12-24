//! What each component may do with its own connection. The manifest decides who
//! is connected at all; this table decides for whom it speaks.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::actions::Effect;
use synordel_contracts::common::Origin;

pub struct Policy {
    pub origin: Origin,
    pub actions: Vec<String>,
    pub max_effect: Effect,
    /// Origin of what its delegates do.
    pub delegates: Origin,
}

/// Interprets the goals of the user, who confirms its plans.
const INTENT: &str = "intent";

/// Parts of the desktop in which the user acts directly. `testsuite` exists
/// only in test images.
const DESKTOP: &[&str] = &[
    "shell",
    "object-space",
    "console",
    "configuration",
    "monitor",
    "testsuite",
];

/// Holders of `synordel.system.Consent`, besides the manifest.
const CONSENT: &[&str] = &["shell", "testsuite"];

pub fn may_consent(component: &str) -> bool {
    CONSENT.contains(&component)
}

pub fn plans_for_user(component: &str) -> bool {
    component == INTENT
}

pub fn of(component: &str) -> Policy {
    if plans_for_user(component) || DESKTOP.contains(&component) {
        return Policy {
            origin: Origin::User,
            actions: Vec::from(["*".into()]),
            max_effect: Effect::Irreversible,
            delegates: match plans_for_user(component) {
                true => Origin::User,
                false => Origin::Agent,
            },
        };
    }
    // An application offers actions; it has its document and needs no others.
    let harmless = [
        "component.open",
        "system.status",
        "system.time",
        "system.calculate",
    ];
    Policy {
        origin: Origin::Application,
        actions: harmless.iter().map(|&action| action.into()).collect(),
        max_effect: Effect::Observe,
        delegates: Origin::Agent,
    }
}
