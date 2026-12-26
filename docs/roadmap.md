# Roadmap

Order follows user value and `docs/concept/intelligence.md` §16 (foundation →
AI infrastructure → semantics → agents → adaptation). A milestone is a state a
person notices; its bets are GitHub issues with the label `bet`. Versions stay
below 1.0; v0.9.0 = feature complete.

## Delivered: v0.1.0 Foundation

Own kernel, isolated drivers and services, versioned object store, desktop
with contexts and object field, object space, notes, pictures, console, system
monitor, configuration, goals in words with plan, consent and undo. Runs in
the reference VM.

## v0.2.0 Connected

*Synordel exchanges things with the world outside of its window.*

- Import and export: pictures, text, whole collections from and to the host PC;
  export is a plain file, so nobody is locked in.
- Network: Ethernet driver, IP stack and name resolution as isolated
  components; a component reaches only the hosts its grant names; clock from
  the network.
- The display follows the size of the window (virtio-gpu behind
  `contracts/display.sidl`), text clipboard with the host.
- Sound: driver, mixer with deadline class, system sounds off by default,
  playback of audio objects (WAV, FLAC, MP3).
- Updates inside of the system: generations with confirmation and automatic
  return to the last good one (loader support exists).

Done when: a photo and a text from the host are in a context, edited and back
on the host without using a tool outside of Synordel except the VM window; an
update inside of the VM survives a power cut at any moment.

## v0.3.0 Native intelligence

*Models are a managed resource; everything still works without them.*

- `compute` contract: tensors, jobs, budgets; CPU backend with AVX2; jobs run
  in `Background` and never delay the desktop.
- Model manager: models are objects with origin, licence, version; download
  through the network grant; the user sees size and purpose first.
- First uses: search by meaning in the object space (embeddings), a small
  local language model as second `Interpreter` for goals the rules do not
  understand. Its proposals pass the same checks. No embedding model measured
  so far is good enough for the search (`docs/dependencies.md`).

Done when: "Notizen über Urlaub" finds a note that never says "Urlaub"; goals
of a fresh, never tuned test set are understood at least at 95 %, wrong
changes below 1 %; with intelligence off nothing else is missing.

Bets, independent of models:

- #27 Synordel remembers: reminders by goal, all open tasks in one place.
- #28 A context at a glance: tiles show text, picture and what is left to do.
- #29 Notes that connect: links to objects and pictures inside of the text.

## v0.4.0 Semantic system

- Semantic graph: derived relations with origin, model version, confidence;
  visibly different from the user's own; same access limits as their source.
- Content of pictures and documents (OCR, PDF) searchable; context service.
- Document and e-mail kinds as objects.

## v0.5.0 Agents

- Agent runtime: identity, task, mandate, budget, life cycle; event triggers;
  preview, audit and undo of everything an agent did; agents area in the bar.
- Gateway for external models: off by default, per context, shows what leaves
  the machine; keys are capabilities.
- Autonomy levels 0–5 per context.

## v0.6.0 Real hardware

- Start from a USB stick on a supported PC without touching its disks, then
  installation next to other systems.
- USB hubs, Intel/Realtek Ethernet, HD Audio, SATA; IOMMU isolation of
  drivers; mitigations for affected processors; login, lock, encryption of
  the store.
- Native display modes; first GPU (compute and composition).

## v0.7.0–v0.8.0 Platform

- SDK and Synordel Studio: write, test, sign and install a component; actions
  usable by goals at once.
- Browser strategy (own domain per page), office formats, printing.
- Adaptive optimisation with small, versioned, resettable models.

## v0.9.0 Feature complete

Everything above in daily use, handbook for people (German, English),
accessibility (screen reader interface on `describe()`), upgrade path.

## Always

- The VM of `main` starts and keeps the user's data.
- Repairs of main flows go before new bets.
- Known gaps live as issues, not in documents.
