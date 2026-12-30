# Interpreter for goals

Turns `Lege alle Notizen von heute in die Sammlung Archiv` into a plan of typed
actions, in German and English, without a model. `components/intent` runs it;
nothing here changes anything.

| Module | Content |
|---|---|
| `phrase`, `catalogue` | phrases of all actions, matched against the words of a goal |
| `reference` | words to objects: names, `die letzte Notiz`, `alles über Rom`, `diese` |
| `sets` | conditions: older, newer, without, except |
| `moments`, `calc` | time expressions; calculator and units |
| `rules` | readings of a goal, the best one wins; steps joined by `und`, `dann` |
| `advice` | suggestions while typing, reasons when nothing is understood |
| `dialogue` | questions about unclear goals, follow-ups on the last result |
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
errors do not matter; polite words are left out before, and spoken articles
(`ne`, `nen`) are read like written ones. A phrase of slots only,
such as `{object}`, counts only for a complete goal and a certain match. Write
the infinitive at the end as a phrase of its own (`{object} löschen`).

## Choice between readings

Every reading has a rank: 100, plus 4 for each word of the phrase, minus
typing errors, uncertain names, words in free texts and whatever had to be
assumed. The best one is the first plan; others follow only if they are as
good, for example two objects with the same name. `confidence` is the part of
it that concerns the user: a plan below 90 rests on a guess, so the desktop
should show it even if it could run at once.

Names that several objects have, also in a list, give several plans, and the
sentence says where each one is and when it was changed; objects that share
this too are numbered by creation. Of one name the first four are offered,
`Plan.others` counts the rest. A list of names with more than four combinations
is refused.

A description of a set is taken literally if the action changes something: the
name of the collection fits but for its form (no typing errors), names have the
whole word, and what was found by content makes the plan a guess. What stands
behind a name counts, too: `Einkauf zu Weihnachten` is not any `Einkauf`.

Content counts for a change only with whole words but for their endings
(`Query.whole_words`): `über Rom` is not `Stromrechnung`. Names also count if a
word begins them (`Romreise`).

## Conditions

A description of objects may be limited; limits combine, also with `und`:

| Says | Meaning |
|---|---|
| `älter als eine Woche`, `seit zwei Wochen nicht geändert` | last changed before that |
| `neuer als zwei Tage` | created since |
| `außer X und Y`, `bis auf …`, `aber nicht …`, `all except …` | the described objects without these, each item a name, `die letzten drei` or a description |
| `alle bis auf die neueste Notiz`, `all but the note X` | the noun of the exception names the set, here notes; exceptions of different kinds are refused. `alles`, `everything` and a whole kind (`außer den Bildern`) keep the set |
| `ohne Schlagwort`, `ohne das Schlagwort X` | by tags |
| `in Urlaub, die nicht in Archiv sind` | in one collection, not in another |
| `die drei größten`, `die zwei kleinsten` | by content size; collections have none |

A slot with such a word is read completely or not at all: no fuzzy name, no
search for the words. The part not understood is named and nothing changes. The
objects are chosen when the plan is made; what changes later is not caught.
Sets and names joined with `und` are one set, their union, in one step
(`die drei größten Objekte und die Notizen ohne Schlagwort`), for every action
that takes several objects. Each part is understood to its last word; a part
that only names a condition nothing meets adds nothing. `aus Y` behind such a
list takes each part out of Y, and `entferne … aus Y` never deletes. After a
list of exceptions (`außer …`) a further `und` goes on with it for a name, a
plain kind said the same way (`außer den Bildern und den Videos`) or a number
after a number; anything else is refused, as it could be one more exception or
one more set. A collection said `in` somewhere in the first of two commands is
never read as where its objects go (`Verschiebe die Bilder in Urlaub und die
Notizen nach Archiv`).

A set that nothing meets says so. The collection a set goes to is not part of
it (`alles außer den Bildern nach Archiv`).

## Dialogue

One question instead of a refusal, never a guess:

| Unclear | Question |
|---|---|
| a name of several objects, several readings | which one; candidates with kind, place, time, first words |
| a name nothing has, at most four words | which of the related or recent objects; the words are replaced in the goal and it is read again |
| a required value or target | asked for; `lösche` alone never takes the object in view |

Answers: a candidate, its position (`die zweite`, `2`, `last`), age (`die
neuere`), collection (`die aus Archiv`), name or kind; words of one's own where
`free`; `nein`, `cancel`, `doch nicht` close it. Other words are read as a new
goal, else the question stays.

Follow-ups, within ten minutes of the last result and in the same context:

| Says | Meaning |
|---|---|
| `und jetzt in die Sammlung X`, `lösche sie`, `und löschen` | about its objects |
| `nur die ersten zwei`, `only the last one` | of a search, those; of a change, undone and done for those |
| `lösche die erste`, `die ältesten zwei`, `all but the first`, `them all` | that position within its objects; the goal is read about those |
| `doch nicht`, `never mind` | the change is taken back |

A position (`die erste`, `erste`, `die alle`, `the top one`) without a noun or
description of its own is about the last result, however the rest is worded:
resolved within it and shown first, else not understood. Unshown, only a plan
that looks or changes no object goes on. A description of its own is a kind the
last result does not hold, a time or part (`Zeile`, `Version`), `aus` / `from` /
`in` and a collection, `von` / `seit` and a time, a tag or age condition, a noun before an exception
(`alle Notizen bis auf …`), or a word of an object's name. Such a word counts
only if it is no function word (`für`, `den`) and all the plan changes has it.
Without a result that counts, nothing changes. Words that only point (`die anderen`, `davon die Bilder`)
are no missing name: not understood, no candidates.

A change that rests on an earlier result is shown before it runs. Without a
result that counts, the answer says why. With an object in view `diese Notiz`
and, without a last result, `sie` mean that one.

A search takes a few words: a sentence, or a description that was not
understood, is refused and never ends in “Nichts gefunden”. What does not exist
(lock screen, screenshot, print, mail, web, reminders) is said, without
suggestions.

## Large sets

Up to 8 objects are named; beyond that a sentence gives their number and
condition, and `Intent.objects` lists them page by page. An action for one
object is repeated for each, at most 100 times; a goal holds at most 200 steps.
All steps of a plan are undone together. Irreversible actions name up to 20
objects.

Collections:

- `alle Notizen in A und B` takes the notes of both. Once the goal says where
  from (`aus A`, `out of A`), with any verb, a further part is a collection to
  change only if it is called one (`und die Sammlung B`). A misspelled or
  ambiguous further collection is refused.
- `Entferne die Notiz aus X` takes the note out of X: the one in view if it is
  in X, else one of those in X.
- With two collections of one name, each plan takes out of one what is in it.
- `Leere den Papierkorb` erases what the button does, closed contexts too.

`neue Notiz` is what the goal itself makes or an object of that name, never the
one in view.

## Other interpreters

`Interpreter` is the seam for models: it gets the goal and `Knowledge` and
returns proposals. `Proposal::check` accepts only calls the catalogue knows,
and execution needs a mandate from the action service like everything else.

## Measured

`tests/corpus/`: 326 German and 179 English goals, 190 mixed ones in
`fresh.txt`, 54 about collections in `collections-*.txt`, 108 about conditions in
`conditions-*.txt`; all have to be read as
expected. Accuracy on goals the rules had
never seen: 93 % (123 goals), 82 % (67 goals in freer words); of the 20 misses
11 were refused, 6 would have made a wrong reversible change. Measure a new
claim with new goals.

`suggest` with 10,000 objects: median 0.3 ms, at most 0.7 ms (release build), conditions included.

Blind sentences (2 × 200, written by qwen3.5:9b from the changelog and an
object list, none corrected; many ask for what does not exist): first run 22 %
understood, 14.5 % wrong plans; after fixes by class of error, on new ones,
19 % and 5.5 %. Far from 92 % and under 1 %.

Not understood, on purpose or not yet: conditions on the action (`falls`),
`ohne` with anything but tags, `außer X in Y`, recurring goals.
