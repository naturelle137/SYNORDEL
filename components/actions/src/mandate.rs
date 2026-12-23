//! Mandates: what a client may do. Checked on every call from the client's
//! own mandate up to the first one, so a delegate can never do more than those
//! it got its mandate from, whatever its own says.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use synordel_contracts::actions::{Effect, Mandate};
use synordel_contracts::common::{ObjectId, Origin};

/// Longest chain of delegations.
const MAX_DEPTH: usize = 16;
const MAX_PATTERNS: usize = 64;

/// Why a mandate does not allow a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Action,
    /// Reversible at most.
    Effect,
    /// Observe only.
    Observe,
    Expired,
    Revoked,
    Budget,
}

/// One mandate and where it comes from.
pub struct Node {
    /// Names the lease; unique as long as the service runs.
    pub id: u64,
    pub holder: String,
    pub origin: Origin,
    actions: Vec<String>,
    scope: Option<ObjectId>,
    max_effect: Effect,
    /// Monotonic nanoseconds, 0 = never.
    expires: u64,
    /// Calls left, `None` = unlimited.
    budget: Cell<Option<u32>>,
    revoked: Cell<bool>,
    parent: Option<Rc<Node>>,
}

/// `object.rename` in `object.*`, `*` and itself.
pub fn covers(pattern: &str, action: &str) -> bool {
    match pattern {
        "*" => true,
        _ => match pattern.strip_suffix(".*") {
            // `object.*` also covers the pattern `object.*`.
            Some(group) => action
                .strip_prefix(group)
                .is_some_and(|rest| rest.starts_with('.')),
            None => pattern == action,
        },
    }
}

impl Node {
    /// The mandate of a component, from the policy.
    pub fn root(
        id: u64,
        holder: &str,
        origin: Origin,
        actions: Vec<String>,
        max_effect: Effect,
    ) -> Node {
        Node {
            id,
            holder: holder.into(),
            origin,
            actions,
            scope: None,
            max_effect,
            expires: 0,
            budget: Cell::new(None),
            revoked: Cell::new(false),
            parent: None,
        }
    }

    /// From this one up to the first.
    pub fn chain(self: &Rc<Self>) -> impl Iterator<Item = &Rc<Node>> {
        core::iter::successors(Some(self), |node| node.parent.as_ref())
    }

    pub fn is_root(&self) -> bool {
        self.parent.is_none()
    }

    pub fn parent(&self) -> Option<&Rc<Node>> {
        self.parent.as_ref()
    }

    pub fn revoke(&self) {
        self.revoked.set(true);
    }

    /// Whether any mandate up the chain has ended.
    pub fn alive(self: &Rc<Self>, now: u64) -> Result<(), Refusal> {
        for node in self.chain() {
            if node.revoked.get() {
                return Err(Refusal::Revoked);
            }
            if node.expires != 0 && now >= node.expires {
                return Err(Refusal::Expired);
            }
        }
        Ok(())
    }

    /// Whether the action and its effect are allowed.
    pub fn allows(self: &Rc<Self>, action: &str, effect: Effect, now: u64) -> Result<(), Refusal> {
        self.alive(now)?;
        for node in self.chain() {
            if !node.actions.iter().any(|pattern| covers(pattern, action)) {
                return Err(Refusal::Action);
            }
            if effect > node.max_effect {
                return Err(match node.max_effect {
                    Effect::Observe => Refusal::Observe,
                    _ => Refusal::Effect,
                });
            }
            if node.budget.get() == Some(0) {
                return Err(Refusal::Budget);
            }
        }
        Ok(())
    }

    /// Takes one call from every budget of the chain, or from none.
    pub fn spend(self: &Rc<Self>, now: u64) -> Result<(), Refusal> {
        self.alive(now)?;
        if self.chain().any(|node| node.budget.get() == Some(0)) {
            return Err(Refusal::Budget);
        }
        for node in self.chain() {
            node.budget.set(node.budget.get().map(|left| left - 1));
        }
        Ok(())
    }

    /// Collections that objects have to be members of, each once.
    pub fn scopes(self: &Rc<Self>) -> Vec<ObjectId> {
        let mut out = Vec::new();
        for scope in self.chain().filter_map(|node| node.scope) {
            if !out.contains(&scope) {
                out.push(scope);
            }
        }
        out
    }

    /// A mandate derived from this one. `None` if it asks for more: the checks
    /// would refuse that anyway, but its holder should know at once.
    pub fn narrow(
        self: &Rc<Self>,
        id: u64,
        mandate: Mandate,
        origin: Origin,
        now: u64,
    ) -> Option<Node> {
        self.alive(now).ok()?;
        let known = |asked: &String| {
            self.chain()
                .all(|node| node.actions.iter().any(|pattern| covers(pattern, asked)))
        };
        let effect = self
            .chain()
            .all(|node| mandate.max_effect <= node.max_effect);
        let good = !mandate.holder.trim().is_empty()
            && mandate.holder.len() <= 200
            && !mandate.actions.is_empty()
            && mandate.actions.len() <= MAX_PATTERNS
            && mandate.actions.iter().all(known)
            && effect
            && self.chain().count() < MAX_DEPTH;
        good.then(|| Node {
            id,
            holder: mandate.holder,
            origin,
            actions: mandate.actions,
            scope: mandate.scope,
            max_effect: mandate.max_effect,
            expires: mandate.expires,
            budget: Cell::new((mandate.budget > 0).then_some(mandate.budget)),
            revoked: Cell::new(false),
            parent: Some(self.clone()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn user() -> Rc<Node> {
        let all = vec!["*".into()];
        Rc::new(Node::root(
            1,
            "shell",
            Origin::User,
            all,
            Effect::Irreversible,
        ))
    }

    fn mandate(actions: &[&str], max_effect: Effect) -> Mandate {
        Mandate {
            holder: "agent".into(),
            actions: actions.iter().map(|&a| a.into()).collect(),
            scope: None,
            max_effect,
            expires: 0,
            budget: 0,
        }
    }

    fn derive(from: &Rc<Node>, mandate: Mandate) -> Option<Rc<Node>> {
        from.narrow(9, mandate, Origin::Agent, 0).map(Rc::new)
    }

    #[test]
    fn patterns() {
        for (pattern, action, expected) in [
            ("*", "object.rename", true),
            ("*", "object.*", true),
            ("*", "*", true),
            ("object.*", "object.rename", true),
            ("object.*", "object.*", true),
            ("object.*", "*", false),
            ("object.*", "objects.rename", false),
            ("object.*", "object", false),
            ("object.rename", "object.rename", true),
            ("object.rename", "object.*", false),
            ("object.rename", "object.rename_all", false),
            ("", "", true),
            (".*", "object.rename", false),
        ] {
            assert_eq!(covers(pattern, action), expected, "{pattern} {action}");
        }
    }

    #[test]
    fn only_narrower() {
        let agent = derive(&user(), mandate(&["object.*"], Effect::Reversible)).unwrap();
        assert!(derive(&agent, mandate(&["object.rename"], Effect::Observe)).is_some());
        assert!(derive(&agent, mandate(&["*"], Effect::Observe)).is_none());
        assert!(derive(&agent, mandate(&["system.theme"], Effect::Observe)).is_none());
        assert!(derive(&agent, mandate(&["object.*"], Effect::Irreversible)).is_none());
        assert!(derive(&agent, mandate(&[], Effect::Observe)).is_none());
        let allowed = |action, effect| agent.allows(action, effect, 0);
        assert_eq!(allowed("object.rename", Effect::Reversible), Ok(()));
        assert_eq!(
            allowed("object.erase", Effect::Irreversible),
            Err(Refusal::Effect)
        );
        assert_eq!(
            allowed("system.theme", Effect::Observe),
            Err(Refusal::Action)
        );
    }

    #[test]
    fn revoking_ends_everything_below() {
        let user = user();
        let a = derive(&user, mandate(&["*"], Effect::Reversible)).unwrap();
        let b = derive(&a, mandate(&["*"], Effect::Reversible)).unwrap();
        let other = derive(&user, mandate(&["*"], Effect::Reversible)).unwrap();
        a.revoke();
        assert_eq!(b.alive(0), Err(Refusal::Revoked));
        assert_eq!(b.spend(0), Err(Refusal::Revoked));
        assert_eq!(other.alive(0), Ok(()));
        assert!(derive(&b, mandate(&["*"], Effect::Observe)).is_none());
    }

    #[test]
    fn budgets_and_time_count_for_the_whole_chain() {
        let limits = |budget, expires| Mandate {
            budget,
            expires,
            ..mandate(&["*"], Effect::Reversible)
        };
        let a = derive(&user(), limits(2, 100)).unwrap();
        // More than its parent has left, and longer.
        let b = derive(&a, limits(10, 0)).unwrap();
        assert_eq!(b.spend(0), Ok(()));
        assert_eq!(a.spend(0), Ok(()));
        assert_eq!(b.spend(0), Err(Refusal::Budget));
        assert_eq!(b.allows("x.y", Effect::Observe, 0), Err(Refusal::Budget));
        assert_eq!(b.alive(99), Ok(()));
        assert_eq!(b.alive(100), Err(Refusal::Expired));
    }

    #[test]
    fn chains_end() {
        let mut node = user();
        let mut depth = 1;
        while let Some(next) = derive(&node, mandate(&["*"], Effect::Observe)) {
            node = next;
            depth += 1;
        }
        assert_eq!(depth, MAX_DEPTH);
    }
}
