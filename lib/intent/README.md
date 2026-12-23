# Interpreter for goals

Turns `Lege alle Notizen von heute in die Sammlung Archiv` into a plan of typed
actions, in German and English, without a model. `components/intent` runs it;
nothing here changes anything.

| Module | Content |
|---|---|
| `phrase`, `catalogue` | phrases of all actions, matched against the words of a goal |
| `reference` | words to objects: names, `die letzte Notiz`, `alles über Rom`, `diese` |
| `moments`, `calc` | time expressions; calculator and units |
| `rules` | readings of a goal, the best one wins; steps joined by `und`, `dann` |
| `advice` | suggestions while typing, reasons when nothing is understood |
| `index` | names, kinds, times and collections of all objects |

## Phrases

An action is understood because its descriptor has `phrases`. Applications add
theirs when they register (`lib/actions`); without phrases the label works.

```text
de: (benenne|nenne) {object} (in|zu) {name} um
en: rename [the] {object} to {name}
```

| Syntax | Meaning |
|---|---|
| `de:` `en:` | language, for suggestions; goals are understood in all of them |
| `(a\|b c)` `[a]` | one of these; may be missing |
| `{name}` | value of a parameter: objects are looked up, `choices` compared, texts taken as written |
| `{collection!}` | only something that exists, even if the parameter has a `creator` |
| `{object^}` `{object~}` | an object in Recovery; or also there |
| `{text*}` | everything up to the end, word for word; only at the end |
| `{?}` | a description of objects, spread over the parameters `text`, `kind`, `collection`, `tag`, `from`, `to`, `recovery`, `limit` |
| `{?!}` | the same, but not just any words |
| `{theme=dark}` | value the phrase itself gives; `{object=recovery}` = all objects in Recovery |
| `-` as the only phrase | the action is not for goals in words |

Upper and lower case, umlauts, endings (`öffne`, `öffnen`) and one or two typing
errors do not matter; polite words are left out before. A phrase of slots only,
such as `{object}`, counts only for a complete goal and a certain match. Write
the infinitive at the end as a phrase of its own (`{object} löschen`).

## Choice between readings

Every reading has a rank: 100, plus 4 for each word of the phrase, minus
typing errors, uncertain names, words in free texts and whatever had to be
assumed. The best one is the first plan; others follow only if they are as
good, for example two objects with the same name. `confidence` is the part of
it that concerns the user: a plan below 90 rests on a guess, so the desktop
should show it even if it could run at once.

## Other interpreters

`Interpreter` is the seam for models: it gets the goal and `Knowledge` and
returns proposals. `Proposal::check` accepts only calls the catalogue knows,
and execution needs a mandate from the action service like everything else.

## Measured

`tests/corpus/` has 299 German and 174 English goals the rules were tuned
with, all as expected, and 190 that were written before. The first run over
those was the honest measure: 115 of 123 (93 %), and 55 of 67 (82 %) for a
second set in freer words. Of the 20 misses 11 were not understood, three
opened or searched something else, and six would have made a wrong change, all
of them reversible; the worst moved all notes instead of those of one
collection. Both sets are regression tests now, so a new claim needs new goals.

`suggest` with 10,000 objects: median 2.4 ms, at most 3.6 ms (release build).

Not understood, on purpose or not yet: conditions (`falls`), comparisons
(`älter als ein Jahr`), exceptions (`alle außer`), recurring goals, numbers of
objects above 8 for actions that take one object at a time.
