//! The user's word on irreversible actions. Only the desktop shell can give
//! it, once, for exactly one call.

use alloc::rc::{Rc, Weak};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::time::Duration;

use synordel_action_kit::Arguments;
use synordel_contracts::actions::consent::Request;
use synordel_rt::exec::select;
use synordel_rt::sync::Notify;
use synordel_rt::{random, time};

use crate::mandate::Node;

const SECOND: u64 = 1_000_000_000;
/// How long a consent can be used.
const VALID: u64 = 120 * SECOND;
/// How long a request waits for an answer.
const PATIENCE: u64 = 600 * SECOND;
/// How often somebody who waits looks whether the request is still open.
const LOOK: Duration = Duration::from_secs(5);
/// The same question is not asked again before.
const AGAIN: u64 = SECOND;
const MAX_TOKENS: usize = 256;
const MAX_REQUESTS: usize = 64;
/// Of one delegate, so that it cannot crowd out others.
const MAX_OF_ONE: usize = 8;

struct Token {
    token: u64,
    action: String,
    arguments: Arguments,
    expires: u64,
}

struct Pending {
    request: Request,
    arguments: Arguments,
    node: Weak<Node>,
    expires: u64,
    /// When the user was asked last.
    asked: u64,
    /// The user agreed; the delegate can repeat the call.
    allowed: bool,
}

/// What the user has said to a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing yet.
    Open,
    Allowed,
    /// Refused, or no longer open.
    Refused,
}

#[derive(Default)]
pub struct Consents {
    tokens: RefCell<Vec<Token>>,
    pending: RefCell<Vec<Pending>>,
    answered: Notify,
}

impl Consents {
    fn tidy(&self, now: u64) {
        self.tokens.borrow_mut().retain(|token| token.expires > now);
        self.pending.borrow_mut().retain(|pending| {
            let alive = pending
                .node
                .upgrade()
                .is_some_and(|node| node.alive(now).is_ok());
            pending.expires > now && alive
        });
    }

    pub fn grant(&self, action: &str, arguments: Arguments, now: u64) -> u64 {
        self.tidy(now);
        // Unpredictable, so that nobody else can use it.
        let token = random::u64().max(1);
        let mut tokens = self.tokens.borrow_mut();
        if tokens.len() >= MAX_TOKENS {
            tokens.remove(0);
        }
        tokens.push(Token {
            token,
            action: action.into(),
            arguments,
            expires: now.saturating_add(VALID),
        });
        token
    }

    /// Uses up the token; false if it is not for this call.
    pub fn redeem(&self, token: u64, action: &str, arguments: &Arguments, now: u64) -> bool {
        self.tidy(now);
        let mut tokens = self.tokens.borrow_mut();
        let found = tokens.iter().position(|known| known.token == token);
        // Used up in any case: a wrong use is suspicious.
        found
            .map(|index| tokens.remove(index))
            .is_some_and(|known| known.action == action && known.arguments == *arguments)
    }

    /// Whether the user has allowed this delegate this call; counts once.
    pub fn answered(&self, node: &Rc<Node>, action: &str, arguments: &Arguments, now: u64) -> bool {
        self.tidy(now);
        let mut pending = self.pending.borrow_mut();
        let found = pending.iter().position(|pending| {
            pending.allowed
                && pending.node.as_ptr() == Rc::as_ptr(node)
                && pending.request.action == action
                && pending.arguments == *arguments
        });
        found.map(|index| pending.remove(index)).is_some()
    }

    /// Waits until the user has answered what `ask` has asked for this call.
    /// Allowed, it still has to be made.
    pub async fn wait(&self, node: &Rc<Node>, action: &str, arguments: &Arguments) -> bool {
        loop {
            match self.verdict(node, action, arguments, time::Instant::now().0) {
                Verdict::Open => {}
                Verdict::Allowed => return true,
                Verdict::Refused => return false,
            }
            // Requests also end by themselves.
            select(self.answered.notified(), time::sleep(LOOK)).await;
        }
    }

    fn verdict(&self, node: &Rc<Node>, action: &str, arguments: &Arguments, now: u64) -> Verdict {
        self.tidy(now);
        let pending = self.pending.borrow();
        let own = pending.iter().find(|pending| {
            pending.node.as_ptr() == Rc::as_ptr(node)
                && pending.request.action == action
                && pending.arguments == *arguments
        });
        match own {
            None => Verdict::Refused,
            Some(pending) if pending.allowed => Verdict::Allowed,
            Some(_) => Verdict::Open,
        }
    }

    /// The caller does not wait any more.
    pub fn withdraw(&self, node: &Rc<Node>, action: &str, arguments: &Arguments) {
        self.pending.borrow_mut().retain(|pending| {
            pending.node.as_ptr() != Rc::as_ptr(node)
                || pending.request.action != action
                || pending.arguments != *arguments
        });
    }

    /// Asks the user; `None` if the same question has been asked just now or
    /// there are too many. `waits`: see `Consent.Request`.
    pub fn ask(
        &self,
        node: &Rc<Node>,
        (action, arguments): (&str, &Arguments),
        preview: &str,
        waits: bool,
        now: u64,
        time: i64,
    ) -> Option<Request> {
        self.tidy(now);
        let mut pending = self.pending.borrow_mut();
        let own = pending
            .iter_mut()
            .filter(|pending| pending.node.as_ptr() == Rc::as_ptr(node));
        let mut count = 0;
        for open in own {
            count += 1;
            if open.request.action == action && open.arguments == *arguments {
                // The user has put it off and wants it after all.
                let again = now > open.asked.saturating_add(AGAIN);
                open.asked = now;
                return again.then(|| open.request.clone());
            }
        }
        if count >= MAX_OF_ONE || pending.len() >= MAX_REQUESTS {
            return None;
        }
        let request = Request {
            id: random::u64().max(1),
            holder: node.holder.clone(),
            action: action.into(),
            arguments: arguments.as_slice().to_vec(),
            preview: preview.into(),
            time,
            waits,
        };
        pending.push(Pending {
            request: request.clone(),
            arguments: arguments.clone(),
            node: Rc::downgrade(node),
            expires: now.saturating_add(PATIENCE),
            asked: now,
            allowed: false,
        });
        Some(request)
    }

    pub fn requests(&self, now: u64) -> Vec<Request> {
        self.tidy(now);
        let pending = self.pending.borrow();
        let open = pending.iter().filter(|pending| !pending.allowed);
        open.map(|pending| pending.request.clone()).collect()
    }

    /// False if the request is no longer open.
    pub fn answer(&self, request: u64, allow: bool, now: u64) -> bool {
        self.tidy(now);
        let mut pending = self.pending.borrow_mut();
        let found = pending
            .iter()
            .position(|pending| pending.request.id == request && !pending.allowed);
        let Some(index) = found else {
            return false;
        };
        if allow {
            pending[index].allowed = true;
            pending[index].expires = now.saturating_add(VALID);
        } else {
            pending.remove(index);
        }
        drop(pending);
        self.answered.notify_all();
        true
    }
}
