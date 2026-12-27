# Intent service

`contracts/intent.sidl`: `interpret` proposes plans, `execute` carries one out,
`items` lists the objects of a step, `objects` those of a plan or step page by
page. The shell talks in dialogue: `converse` and `answer` reply with plans, one
question or a reason. The rules are in `lib/intent`.

- **Index:** all objects (the 50,000 changed last) with their collections in
  memory, kept up to date by the events of the store. `interpret` waits for
  changes that were just made.
- **Execution:** a mandate for exactly the actions of the plan and their number,
  five minutes at most, revoked afterwards. An id in the arguments whose first
  15 bytes are zero is the result of an earlier step. If a step fails, the
  earlier ones are taken back; `Result.completed` says how many could not be.
- **Irreversible steps:** the shell gets one token for each from
  `Consent.grant(step.action, step.arguments)` and calls
  `execute_with_consent`; `execute` answers `Denied`.
- **Undo:** one token for the whole plan; `system.undo` takes its steps back
  together.
- Plans belong to the connection, work once and expire after ten minutes.
- **Dialogue** (per connection, lost with it): one open question, closed by the
  next goal, `answer` or `dismiss`; the last result (`execute`, or `done` for
  what the client carried out itself). `moved_on` ends what can be referred to.
  A plan that takes the last result back or cuts it down runs `undo` first.
- Candidates of a question show the first words of a note or text.
- `advise` says why a goal was not understood and what would work.
