# Action service

`contracts/actions.sidl`: every function of the system behind one interface,
the same for the desktop, the console, the intent service and agents.

A call is: find the action → check the arguments → check the mandate → ask for
consent if nothing can bring it back → take one from the budget → do it → write
it down. `reason()` tells the user why the last request failed.

## Who may do what

The manifest decides who is connected, `src/policy.rs` for whom they speak:

| Component | Mandate |
|---|---|
| `shell`, `object-space`, `console`, `configuration`, `monitor` | the user: everything |
| `intent` | the user, who has confirmed the plan |
| all others | nothing on objects; they can offer actions |

`delegate` derives a narrower mandate. Checks go through the whole chain up to
the first one, so a delegate never has more than those above it, and `revoke`
ends everything derived. A mandate also ends with the connection that gave it.
With `scope`, every object in the arguments has to be a direct member of that
collection, results contain only members, and new objects are put into it.

Irreversible actions need the user each time. The shell shows the preview, gets
a token from `Consent.grant` and passes it to `invoke_with_consent`; the token
works once, for this call, for two minutes. Everybody else calls
`invoke_when_agreed`: the shell gets `requested`, the call waits for the answer
(ten minutes at most) and is carried out at once. Plain `invoke` is refused with
`NeedsConsent` instead, and repeated after the answer.

## Undo and log

Each reversible action is one transaction of the store; its token is part of
the log, so undo works after a restart too. Several changes of one object are
taken back one after the other, newest first; not over later changes. Only
undo of other components' actions ends with them. `system.undo` takes back the
newest action, or all steps of a plan.

The log is in objects of kind `system/audit`: 64 entries each, the newest 16
objects are kept. It has everything except what the user only looks at, and
all refusals. No action can change these objects.

## Actions of other components

`lib/actions` has the provider side with an example. Ids are `noun.verb`; the
prefixes in `catalogue::RESERVED` belong to the system. All descriptors of
others together have 20 KiB, because the list is one message.

A new action of the system: descriptor and phrases in `src/catalogue.rs`, texts
in `i18n/`, the work in `objects.rs` or `system.rs`, goals in
`lib/intent/tests/corpus/`.
