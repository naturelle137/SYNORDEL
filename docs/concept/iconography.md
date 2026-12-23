Synordel "Native Iconography / Digital Geometry" (Entwurf 01, i.e. draft 01): icon philosophy, construction rules, icon catalogue. States the vision (target); where they differ, `docs/architecture.md` and `docs/design.md` state what is binding for the implementation.

# Native Iconography

## Status

- **Draft 01, no final approval.** 20 geometric system icons as a first development study.
- Proposal: all names, geometric forms and metaphor mappings below, including names of desktop concepts. They do not change the project architecture.
- Fixed (defined elsewhere, not replaced here): architecture principles (project documentation), brand palette and modular Y brand mark (brand system).
- "Digital Geometry" is the working title of an extensible visual language whose icons are built from recurring geometric primitives.

## 1. Philosophy

- Depict digital entities, relationships, boundaries, states and transformations; not physical objects.
- No paper or office metaphors (desk, file folder, wastebasket, documents, clipboard). Do not merely modernise them; express Synordel's native architecture visually.

| Architecture principle (fixed) | Derived visual idea (proposal) |
|---|---|
| Everything is a Typed Object / Data Object First | Entities instead of paper files; types and functions can become visible |
| Everything has Semantics | Relationships and contexts instead of exclusively hierarchical storage locations |
| Everything is a Capability | Explicitly controlled access instead of universal permission |
| Everything is Versioned | Discrete states and branches instead of file copies as the default metaphor |
| User Intent is Authority | Make user intent and authorised actions visually distinguishable |
| Intelligence is not authority | Depict intelligence, agents, delegation and permissions separately |
| Component First | Isolated, combinable functional building blocks as modular forms |

## 2. Geometric alphabet (proposal)

Combine six primitives into a visual grammar instead of designing each icon independently, so users recognise recurring meanings without learning every icon in isolation.

| Primitive | Keywords | Meaning |
|---|---|---|
| Entity (Entität) | identity, object | Independent, identifiable digital unit |
| Relation (Relation) | connection, reference | Explicit relationship between entities |
| Layer (Ebene) | state, abstraction | Multiple states or levels of representation |
| Domain (Domäne) | isolation, context | Defined boundary around an entity or context |
| Transformation (Transformation) | action, change | Directed transition from one state to another |
| Convergence (Konvergenz) | intelligence, synthesis | Bringing together information and relationships |

- The form studies illustrate the alphabet; they are not additional approved system icons.
- Fixed: the existing modular Y brand mark stays unchanged: three separate areas (Flächen), defined gaps, controlled interfaces.
- The mark's formal language is a starting point for the icon system; do not turn every icon into a brand logo.

## 3. Office metaphors to native concepts (proposal)

- A Collection groups references, not physical storage locations.
- An Object can belong to multiple Collections and Contexts without being duplicated.
- An Object Space makes the object landscape accessible.
- A View is another projection of the same data.
- Per the architecture, the classic folder can still exist as a possible view; it is not the fundamental organisational structure.

Column "Draft 01": `open` = no icon exists in draft 01 yet.

| Classic metaphor | Synordel concept | Form idea | Draft 01 |
|---|---|---|---|
| File | Object | Independent geometric entity | in catalogue |
| Folder | Collection | Grouping of several entities | in catalogue |
| File explorer | Object Space | Navigable field of objects | in catalogue |
| Project folder | Context | Reference space with a central object | in catalogue |
| Link (Verknüpfung) | Relation | Two connected entities | in catalogue |
| Save | Commit | Adoption of a new state | open |
| Save as | Branch | Branching off an object version, if an alternative development is intended | in catalogue |
| Wastebasket | Recovery | Separated, recoverable state | open |
| Magnifying glass | Discovery | Focusing within an object field | in catalogue |
| Key | Capability | Controlled passage | in catalogue |
| Gear | Configuration | Adjustable system parameters | in catalogue |
| Robot | Agent | Independent directed entity | in catalogue |
| Magic wand | Intelligence | Bringing information together | in catalogue |
| Cloud | Remote Resource | Resource outside the local domain | open |
| Floppy-disk backup | Snapshot | Frozen system state; no substitute for an independent backup | in catalogue |
| Program shortcut | Action / Component | Executable function or modular functional building block | in catalogue |

- Mappings are not complete functional equivalences: e.g. Branch is not every form of "Save as".
- Arrows, plus, minus, playback and geometric direction symbols may be kept: they are functional symbols, not outdated office metaphors.

## 4. Visual identity and construction rules

Fixed: brand palette (sRGB) and brand mark are adopted unchanged.

| Colour | Hex | Role |
|---|---|---|
| Synordel Ink | `#101820` | Deterministic foundation |
| Synordel Blue | `#397FCB` | Brand accent |
| Synordel Frost | `#F4F7FA` | Clarity and transparency |
| Synordel Deep Blue | `#2E6DB5` | Functional blue |
| Synordel Light Blue | `#71ADF0` | Functional blue |
| Synordel Slate | `#667482` | Neutral |
| Synordel Silver | `#A5B2C0` | Neutral |

Icon rules (draft 01):

- Follow the brand system's precise, sovereign, timeless technological minimalism.
- Precise shapes, deliberate negative space; prefer 45° and 90° geometry.
- Clear silhouettes; meaning should not depend on colour alone.
- No gradients, glass look, glow effects or artificial science-fiction aesthetics.
- Uniform 24 × 24 construction grid for the 20 existing vector icons.
- Light and Dark as two-colour variants; one shared monochrome SVG master using `currentColor` for both appearances.
- Size samples at 16, 24 and 32 px. Open: individual pixel optimisation.
- Long-term possibility: icons additionally express typed properties, relationships and states. Open: state representation and colour coding are not yet specified.

## 5. Icon catalogue (draft 01)

- 20 motifs in four groups × 3 SVG file variants (two-colour Light, two-colour Dark, monochrome) = 60 files.
- 4 appearances per motif: two-colour and monochrome, each on light and dark backgrounds.

| Group | Icon | German name | Meaning |
|---|---|---|---|
| 01 Entities (Entitäten) | Object | Objekt | Independent typed data object |
| 01 | Collection | Sammlung | Grouping of references, not a physical storage location |
| 01 | Object Space | Objektraum | Entry point to a connected object landscape |
| 01 | Context | Kontext | Reference space for related objects and activities |
| 01 | Relation | Beziehung | Explicit relationship between two objects |
| 02 Orientation & time (Orientierung & Zeit) | View | Sicht | Another projection of the same objects |
| 02 | Discovery | Entdecken | Explicit focusing on part of the object field |
| 02 | Version | Version | Discrete states of the same object |
| 02 | Branch | Verzweigung | Alternative development branch of an object version |
| 02 | Snapshot | Momentaufnahme | Frozen state, not necessarily a backup |
| 03 Acting (Handeln) | Intent | Absicht | Explicit goal of the user |
| 03 | Action | Aktion | Typed, executable operation |
| 03 | Component | Komponente | Isolated, combinable functional building block |
| 03 | Workflow | Ablauf | Structured sequence of typed actions |
| 03 | Agent | Agent | Independent executable entity with a mandate (Auftrag) |
| 04 Intelligence & authority (Intelligenz & Autorität) | Delegation | Delegation | Handing over a mandate (Auftrag) to another entity |
| 04 | Intelligence | Intelligenz | Synthesis of several information sources |
| 04 | Capability | Berechtigung | Explicitly authorised means of access |
| 04 | Isolation | Isolation | Closed protection domain |
| 04 | Configuration | Konfiguration | Declarative parameters of the system |

## 6. Open points

- Check recognisability, optical balance and pixel-optimised masters at small sizes (especially 16 and 24 px).
- Test visual distinguishability, contrast, accessibility and comprehension with users.
- Develop further icons (including Commit, Recovery, Remote Resource) and systematic state variants.
- Align terminology and integration with the actual desktop interaction.

## 7. Scope and basis

- Rejected: the two earlier generated image studies, because of glass look, gradients and too conventional a formal language. Not part of the vector icon system.
- The catalogue reproduces the 20 existing initial motifs of the conversation draft unchanged; this implies no final technical or design approval.
- Basis: project documentation (architecture principles, brand identity), Visual Brand System draft 02 (palette, Y brand mark), conversation concept "Native Iconography / Digital Geometry" draft 01 (catalogue, SVG package).
