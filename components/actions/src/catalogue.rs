//! The actions of the system itself: descriptors and phrases.

use alloc::vec::Vec;

use synordel_action_kit::{Describe, choice, object, parameter, text};
use synordel_contracts::actions::{ActionDescriptor, Effect, Parameter, ParameterChoice};
use synordel_contracts::common::{Value, ValueType};
use synordel_contracts::components::components::Info;
use synordel_i18n::Locale;

use crate::Texts;

pub const COLLECTION: &str = "system/collection";
/// A place of the desktop.
pub const CONTEXT: &str = "system/context";
pub const NOTE: &str = "text/note";
const ANY: &[&str] = &["*"];

fn many(parameter: Parameter) -> Parameter {
    Parameter {
        many: true,
        ..parameter
    }
}

fn optional(parameter: Parameter) -> Parameter {
    Parameter {
        required: false,
        ..parameter
    }
}

/// A collection that is made if it is missing.
fn collection(name: &str, label: &str) -> Parameter {
    Parameter {
        creator: "collection.create".into(),
        ..object(name, label, &[COLLECTION])
    }
}

fn chosen(name: &str, label: &str, kind: ValueType, choices: Vec<ParameterChoice>) -> Parameter {
    Parameter {
        choices,
        ..parameter(name, label, kind)
    }
}

fn word(value: &str, label: &str, words: &[&str]) -> ParameterChoice {
    choice(Value::Text(value.into()), label, words)
}

/// Values of `appearance.scale` in per cent.
pub const SCALES: [i64; 9] = [100, 125, 150, 175, 200, 225, 250, 275, 300];
/// One step from the current one.
pub const LARGER: i64 = 1;
pub const SMALLER: i64 = -1;

/// Prefixes of ids that no other component may use.
pub const RESERVED: &[&str] = &[
    "object.",
    "collection.",
    "store.",
    "system.",
    "component.",
    "exchange.",
    "task.",
    "network.",
    "media.",
];

/// All actions of the system. `components` are those of the component manager,
/// empty if it does not answer.
pub fn describe(locale: Locale, components: &[Info]) -> Vec<ActionDescriptor> {
    let t = Texts::new(locale);
    let mut out = objects(&t);
    out.extend(tasks(&t));
    out.extend(media(&t));
    let applications = components
        .iter()
        .filter(|info| info.application)
        .map(|info| word(&info.id, &info.label, &names(info)))
        .collect();
    let restartable = components
        .iter()
        .filter(|info| !info.application && info.id != "init")
        .map(|info| word(&info.id, &info.label, &names(info)))
        .collect();
    let networked: Vec<ParameterChoice> = components
        .iter()
        .filter(|info| info.id != "init")
        .map(|info| word(&info.id, &info.label, &names(info)))
        .collect();
    let mut scales: Vec<ParameterChoice> = SCALES
        .iter()
        .map(|value| choice(Value::Int(*value), &t.scale_percent(*value), &[]))
        .collect();
    scales.extend([
        choice(
            Value::Int(LARGER),
            t.scale_larger(),
            &["größer", "larger", "bigger"],
        ),
        choice(
            Value::Int(SMALLER),
            t.scale_smaller(),
            &["kleiner", "smaller"],
        ),
    ]);
    out.extend([
        Describe::new("system.theme", t.theme_label(), Effect::Reversible)
            .description(t.theme_description())
            .sentence(t.theme_sentence())
            .icon("theme-dark")
            .parameter(chosen(
                "theme",
                t.parameter_theme(),
                ValueType::Text,
                Vec::from([
                    word(
                        "dark",
                        t.theme_dark(),
                        &[
                            "dunkel", "dunkles design", "dunkler modus", "dunkle oberfläche", "dunkelmodus", "nachtmodus", "dunkles", "dunkle", "dunkle design", "dunkle theme", "dunklen design", "dunklen modus", "dunkles theme",
                            "dark", "dark mode", "dark theme", "night mode",
                        ],
                    ),
                    word(
                        "light",
                        t.theme_light(),
                        &[
                            "hell", "helles design", "heller modus", "helle oberfläche", "hellmodus", "tagmodus", "helles", "helle", "helle design", "helle theme", "hellen design", "hellen modus", "helles theme",
                            "light", "light mode", "light theme", "bright", "day mode",
                        ],
                    ),
                ]),
            ))
            .phrases(&[
                "de: (schalte|schalt|wechsle|wechsel|stelle|stell|ändere) [das] [Design|Theme|Farbschema] (auf|zu|zum|in|ins|in den|in das|auf das|auf den) {theme} [um|ein]",
                "de: (aktiviere|verwende|nimm|wähle|benutze|nutze|setze) [das|den] {theme}",
                "de: (mach|mache) [es|alles|den Bildschirm|die Oberfläche|das Design|das System] [wieder] {theme}",
                "de: wieder {theme}",
                "de: (schalte|schalt|mach|mache) [das|den] {theme} (ein|an)",
                "de: {theme} (aktivieren|einschalten|verwenden|benutzen|anschalten)",
                "de: [das] Design [auf|in] {theme} (ändern|umschalten|umstellen|stellen)",
                "de: Design : {theme}",
                "de: (schalte|schalt|mach|mache) (den Dunkelmodus|den Nachtmodus|das dunkle Design|den dunklen Modus) aus {theme=light}",
                "de: (schalte|schalt|mach|mache) (den Hellmodus|das helle Design|den hellen Modus) aus {theme=dark}",
                "en: (switch|change|set|turn) [the] [theme|appearance|design] to {theme}",
                "en: (use|enable|activate|choose) [the] {theme}",
                "en: (turn|switch) on [the] {theme}",
                "en: (turn|switch) [the] {theme} on",
                "en: make (it|everything|the screen|the interface) {theme} [again]",
                "en: theme : {theme}",
                "en: (turn off|switch off|disable|leave) [the] dark (mode|theme) {theme=light}",
                "en: (turn off|switch off|disable|leave) [the] light (mode|theme) {theme=dark}",
                "{theme}",
            ])
            .build(),
        Describe::new("system.language", t.language_label(), Effect::Reversible)
            .description(t.language_description())
            .sentence(t.language_sentence())
            .icon("language")
            .parameter(chosen(
                "language",
                t.parameter_language(),
                ValueType::Text,
                Vec::from([
                    word("de-DE", "Deutsch", &["deutsch", "german"]),
                    word("en-US", "English", &["englisch", "english"]),
                ]),
            ))
            .phrases(&[
                "de: (stelle|stell|schalte|schalt|ändere|wechsle|wechsel|setze) [die] [Sprache|Systemsprache] (auf|zu|in) {language} [um|ein]",
                "de: (sprich|rede|antworte) [auf] {language} [mit]",
                "de: [die] [Sprache|Systemsprache] [auf|in] {language} (ändern|umstellen|stellen|umschalten)",
                "de: Sprache : {language}",
                "de: Sprache {language}",
                "en: (switch|change|set) [the] [system] [language] to {language}",
                "en: (speak|talk|use|answer) [in] {language}",
                "en: language : {language}",
                "en: language {language}",
                "{language}",
            ])
            .build(),
        Describe::new("system.keymap", t.keymap_label(), Effect::Reversible)
            .description(t.keymap_description())
            .sentence(t.keymap_sentence())
            .icon("keyboard")
            .parameter(chosen(
                "keymap",
                t.parameter_keymap(),
                ValueType::Text,
                Vec::from([
                    word("de", t.keymap_de(), &["deutsch", "deutsche", "deutsches", "german", "qwertz", "de"]),
                    word(
                        "us",
                        t.keymap_us(),
                        &["englisch", "englische", "amerikanisch", "amerikanische", "english", "american", "us", "qwerty"],
                    ),
                ]),
            ))
            .phrases(&[
                "de: (stelle|stell|schalte|schalt|ändere|wechsle|wechsel|setze) [die|das] (Tastatur|Tastaturbelegung|Tastaturlayout) (auf|zu|in) {keymap} [um|ein]",
                "de: (verwende|benutze|nimm|nutze|aktiviere) [die|eine|das] {keymap} (Tastatur|Tastaturbelegung|Tastaturlayout)",
                "de: {keymap} (Tastatur|Tastaturbelegung|Tastaturlayout)",
                "de: (Tastatur|Tastaturbelegung|Tastaturlayout) [auf] {keymap} [umstellen|stellen|ändern]",
                "en: (switch|change|set) [the] keyboard [layout] to {keymap}",
                "en: (use|enable|choose) [the|a|an] {keymap} keyboard [layout]",
                "en: {keymap} keyboard [layout]",
                "en: keyboard [layout] [:] {keymap}",
            ])
            .build(),
        Describe::new("system.scale", t.scale_label(), Effect::Reversible)
            .description(t.scale_description())
            .sentence(t.scale_sentence())
            .icon("view")
            .parameter(chosen(
                "scale",
                t.parameter_scale(),
                ValueType::Int,
                scales,
            ))
            .phrases(&[
                "de: (stelle|stell|setze|ändere) [die] (Skalierung|Größe|Anzeigegröße|Schriftgröße) auf {scale} [%|Prozent] [ein|um]",
                "de: [die] (Skalierung|Größe|Anzeigegröße|Schriftgröße|Zoom) [auf] {scale} [%|Prozent] [stellen|setzen|ändern]",
                "de: (mach|mache|stelle|stell) [es|alles|die Schrift|den Text|die Anzeige|die Symbole] [etwas|ein bisschen|ein wenig|wieder] größer {scale=1}",
                "de: (mach|mache|stelle|stell) [es|alles|die Schrift|den Text|die Anzeige|die Symbole] [etwas|ein bisschen|ein wenig|wieder] kleiner {scale=-1}",
                "de: [alles|die Schrift|Schrift|Text|der Text] [etwas|ein bisschen|ein wenig|wieder] größer [machen|stellen] {scale=1}",
                "de: [alles|die Schrift|Schrift|Text|der Text] [etwas|ein bisschen|ein wenig|wieder] kleiner [machen|stellen] {scale=-1}",
                "de: (alles|die Schrift|der Text|das) ist [mir|viel] zu klein {scale=1}",
                "de: (alles|die Schrift|der Text|das) ist [mir|viel] zu groß {scale=-1}",
                "en: (set|change) [the] [display] (scale|scaling|size|zoom) to {scale} [%|percent]",
                "en: (scale|size|zoom) [to] {scale} [%|percent]",
                "en: (make|set) [it|everything|the text|the font|the screen] [a bit|a little] (bigger|larger) {scale=1}",
                "en: (make|set) [it|everything|the text|the font|the screen] [a bit|a little] smaller {scale=-1}",
                "en: [everything|text|font] (bigger|larger) {scale=1}",
                "en: [everything|text|font] smaller {scale=-1}",
                "en: zoom in {scale=1}",
                "en: zoom out {scale=-1}",
            ])
            .build(),
        Describe::new("component.open", t.component_open_label(), Effect::Observe)
            .description(t.component_open_description())
            .sentence(t.component_open_sentence())
            .icon("play")
            .parameter(chosen(
                "component",
                t.parameter_application(),
                ValueType::Text,
                applications,
            ))
            .phrases(&[
                "de: (öffne|starte|start|zeige|zeig) [die|den|das] [Anwendung|App|Programm] {component}",
                "de: (mach|mache|ruf|rufe) [die|den|das] {component} auf",
                "de: (geh|gehe|wechsle|wechsel) (zu|zur|zum|in die|in den) {component}",
                "de: {component} (öffnen|starten|aufmachen|zeigen|anzeigen)",
                "en: (open|start|launch|run|show) [the] [app|application|program] {component}",
                "en: open up [the] {component}",
                "en: (go|switch) to [the] {component}",
                "{component}",
            ])
            .build(),
        Describe::new("component.restart", t.component_restart_label(), Effect::Irreversible)
            .description(t.component_restart_description())
            .sentence(t.component_restart_sentence())
            .icon("restart")
            .parameter(chosen(
                "component",
                t.parameter_component(),
                ValueType::Text,
                restartable,
            ))
            .phrases(&[
                "de: (starte|start) [den|die|das] [Dienst|Komponente|Treiber] {component} neu",
                "de: {component} neu starten",
                "en: restart [the] [service|component|driver] {component}",
            ])
            .build(),
        Describe::new("network.show", t.network_show_label(), Effect::Observe)
            .description(t.network_show_description())
            .sentence(t.network_show_sentence())
            .icon("network")
            .phrases(&[
                "de: wer (war|ist) [gerade|heute|alles] (im|am) (Netz|Netzwerk|Internet)",
                "de: wer (nutzt|benutzt|nutzte|benutzte) [gerade|heute] das (Netz|Netzwerk|Internet)",
                "de: (zeige|zeig) [mir] [den] (Netzwerkverkehr|Netzverkehr|Datenverkehr)",
                "de: (Netzwerkverkehr|Netzverkehr|Datenverkehr) [anzeigen|zeigen]",
                "en: who (used|uses|is using|is on|was on) [the] (network|internet|net)",
                "en: [show] [the] (network activity|network traffic)",
            ])
            .build(),
        Describe::new("network.block", t.network_block_label(), Effect::Reversible)
            .description(t.network_block_description())
            .sentence(t.network_block_sentence())
            .icon("network")
            .parameter(chosen(
                "component",
                t.parameter_component(),
                ValueType::Text,
                networked.clone(),
            ))
            .phrases(&[
                "de: (entziehe|entzieh|sperre|sperr) [dem|der] {component} (das Netz|den Netzzugriff|das Internet)",
                "de: (entziehe|entzieh|sperre|sperr) (das Netz|den Netzzugriff) (für|von) {component}",
                "en: (block|revoke) [the] network [access] (for|of) {component}",
                "en: (take away|remove) [the] network [access] (from|of) {component}",
            ])
            .build(),
        Describe::new("network.allow", t.network_allow_label(), Effect::Irreversible)
            .description(t.network_allow_description())
            .sentence(t.network_allow_sentence())
            .icon("network")
            .parameter(chosen(
                "component",
                t.parameter_component(),
                ValueType::Text,
                networked,
            ))
            .phrases(&[
                "de: (gib|erlaube|erlaub) [dem|der] {component} [wieder] (das Netz|den Netzzugriff|das Internet) [wieder] [zurück]",
                "en: (allow|restore|give back) [the] network [access] (for|to|of) {component}",
            ])
            .build(),
        Describe::new("network.disconnect", t.network_disconnect_label(), Effect::Irreversible)
            .description(t.network_disconnect_description())
            .sentence(t.network_disconnect_sentence())
            .icon("stop")
            .parameter(parameter("connection", t.parameter_connection(), ValueType::Int))
            .phrases(&[
                "de: (trenne|trenn|beende|beend) [die] Verbindung {connection}",
                "en: (end|close|disconnect) [the] connection {connection}",
            ])
            .build(),
        Describe::new("system.restart", t.restart_label(), Effect::Irreversible)
            .description(t.restart_description())
            .sentence(t.restart_sentence())
            .icon("restart")
            .phrases(&[
                "de: (starte|start) [den|das|dich] [Rechner|Computer|PC|System] neu",
                "de: [den|das] [Rechner|Computer|PC|System] neu starten",
                "de: (Neustart|Reboot)",
                "de: (mach|mache) einen Neustart",
                "en: (restart|reboot) [the] [computer|system|machine|pc]",
            ])
            .build(),
        Describe::new("system.shutdown", t.shutdown_label(), Effect::Irreversible)
            .description(t.shutdown_description())
            .sentence(t.shutdown_sentence())
            .icon("power")
            .phrases(&[
                "de: (fahre|fahr) [den|das|dich] [Rechner|Computer|PC|System] (herunter|runter)",
                "de: (schalte|schalt|mach|mache) (den Rechner|den Computer|den PC|das System|dich) (aus|ab)",
                "de: [den|das] [Rechner|Computer|PC|System] (ausschalten|herunterfahren|runterfahren|abschalten)",
                "en: (shut down|shutdown|power off|power down|turn off|switch off) [the] [computer|system|machine|pc]",
                "en: (turn|switch|shut) the (computer|system|machine|pc) (off|down)",
            ])
            .build(),
        Describe::new("system.status", t.status_label(), Effect::Observe)
            .description(t.status_description())
            .sentence(t.status_sentence())
            .icon("monitor")
            .returns(ValueType::Text)
            .parameter(optional(chosen(
                "about",
                t.parameter_about(),
                ValueType::Text,
                Vec::from([
                    word("memory", t.status_memory(), &[]),
                    word("storage", t.status_objects(), &[]),
                    word("uptime", t.status_uptime(), &[]),
                ]),
            )))
            .phrases(&[
                "de: wie geht es (dir|dem System|dem Rechner|dem Computer)",
                "de: (zeige|zeig) [den] (Status|Systemstatus|Systemzustand|Zustand des Systems)",
                "de: (Status|Systemstatus|Systemzustand) [anzeigen|zeigen]",
                "de: (wie viel|wieviel) Arbeitsspeicher (ist|habe ich|gibt es) [noch] [frei|übrig] {about=memory}",
                "de: (wie viel|wieviel) freien Arbeitsspeicher (habe ich|gibt es) [noch] {about=memory}",
                "de: (wie viel|wieviel) (Speicher|Speicherplatz|Platz) (ist|habe ich|gibt es) [noch] [frei|übrig] {about=storage}",
                "de: (wie viel|wieviel) freien (Speicher|Speicherplatz|Platz) (habe ich|gibt es) [noch] {about=storage}",
                "de: läuft (alles|das System) [gut|richtig]",
                "de: (wie lange|seit wann) läuft (das System|der Rechner|der Computer) [schon] {about=uptime}",
                "en: [show] [the] (status|system status|system state)",
                "en: how is the (system|computer) [doing]",
                "en: how are you",
                "en: how much [free] memory (is|do i have|is there) [left|free|available] {about=memory}",
                "en: how much [free] (space|storage|disk space|room) (is|do i have|is there) [left|free|available] {about=storage}",
                "en: how long has (it|the system|the computer) been (running|on) {about=uptime}",
                "en: is everything (ok|okay|fine|running)",
            ])
            .build(),
        Describe::new("system.time", t.time_label(), Effect::Observe)
            .description(t.time_description())
            .sentence(t.time_sentence())
            .icon("clock")
            .returns(ValueType::Text)
            .parameter(optional(chosen(
                "about",
                t.parameter_about(),
                ValueType::Text,
                Vec::from([word("date", t.time_date(), &[]), word("time", t.time_time(), &[])]),
            )))
            .phrases(&[
                "de: wie spät (ist|haben) (es|wir)",
                "de: (wie viel|wieviel) Uhr (ist|haben) (es|wir)",
                "de: (welcher|welchen|welches|was für ein|was für einen) (Tag|Datum|Wochentag) (ist|haben) [wir] heute {about=date}",
                "de: (welchen|welches|was für einen) (Tag|Datum) haben wir {about=date}",
                "de: der (wievielte|wievielten) ist heute {about=date}",
                "de: den wievielten haben wir [heute] {about=date}",
                "de: Uhrzeit",
                "de: Datum {about=date}",
                "en: what time is it",
                "en: (what is|what's) the time",
                "en: (what is|what's) (the|today's) date [today] {about=date}",
                "en: what (day|date) is (it|today) [today] {about=date}",
                "en: time",
                "en: date {about=date}",
            ])
            .build(),
        // The rules recognise calculations by themselves.
        Describe::new("system.calculate", t.calculate_label(), Effect::Observe)
            .description(t.calculate_description())
            .sentence(t.calculate_sentence())
            .returns(ValueType::Text)
            .parameter(text("expression", t.parameter_expression()))
            .phrases(&["-"])
            .build(),
        Describe::new("system.undo", t.undo_label(), Effect::Reversible)
            .description(t.undo_description())
            .sentence(t.undo_sentence())
            .icon("undo")
            .phrases(&[
                "de: [mach|mache|mach das|mache das|nimm das] [wieder] (rückgängig|zurück)",
                "de: [das|letzte Aktion|die letzte Aktion|das letzte] rückgängig [machen]",
                "de: (mach|mache|nimm) (die letzte Aktion|den letzten Schritt|das letzte) (rückgängig|zurück)",
                "en: undo [that|this|it|the last action|the last step]",
                "en: take (that|it) back",
                "en: revert (that|the last action)",
                "de: kann [ich] das [noch] rückgängig machen",
                "en: undo [the] last change [i made]",
            ])
            .build(),
    ]);
    out
}

/// The tasks in the notes. Desktop, object space, console and goals share them.
fn tasks(t: &Texts) -> Vec<ActionDescriptor> {
    let note = object("note", t.task_note(), &[NOTE]);
    let line = parameter("line", t.task_line(), ValueType::Int);
    Vec::from([
        Describe::new("task.find", t.task_find_label(), Effect::Observe)
            .description(t.task_find_description())
            .sentence(t.task_find_sentence())
            .icon("discovery")
            .returns(ValueType::List)
            .parameter(optional(note.clone()))
            .parameter(optional(text("text", t.parameter_text())))
            .phrases(&[
                "de: (zeige|zeig|liste) [mir] [alle] [meine|die] offenen (Aufgaben|Punkte|Todos) [an|auf]",
                "de: [alle] [meine|die] offenen (Aufgaben|Punkte|Todos) [zeigen|anzeigen|auflisten]",
                "de: (zeige|zeig|liste) [mir] [alle] [meine|die] offenen (Aufgaben|Punkte|Todos) (auf|in|aus|von|bei) {note!} [an|auf]",
                "de: (Aufgaben|Todos)",
                "de: was (ist|gibt es) [noch] zu (tun|erledigen)",
                "de: was (muss|müsste) ich [noch] (tun|erledigen|machen)",
                "de: was ist [noch] offen",
                "de: welche (Aufgaben|Punkte|Todos) (habe ich|sind|gibt es) [noch] [offen]",
                "de: was steht noch (auf|in) {note!} [offen]",
                "de: was fehlt [noch] (auf|in|bei) {note!}",
                "de: was (ist|fehlt) (auf|in|bei) {note!} [noch] (offen|zu tun|zu erledigen)",
                "en: (show|list) [me] [all] [my|the] open (tasks|items|todos)",
                "en: [all] [my|the] open (tasks|todos)",
                "en: (show|list) [me] [all] [my|the] open (tasks|items|todos) (on|in|from) {note!}",
                "en: what (is|do i have) [still] to do",
                "en: what do i [still] (have|need) to do",
                "en: what is [still] (open|left to do)",
                "en: what is [still] (missing|open|left) (on|from|in) {note!}",
                "en: what's [still] (missing|open|left) (on|from|in) {note!}",
                "en: what do i [still] need (on|from) {note!}",
            ])
            .build(),
        Describe::new("task.tick", t.task_tick_label(), Effect::Reversible)
            .description(t.task_tick_description())
            .sentence(t.task_tick_sentence())
            .icon("ok")
            .returns(ValueType::List)
            .parameter(optional(note.clone()))
            .parameter(text("text", t.parameter_text()))
            .parameter(optional(line.clone()))
            .parameter(optional(parameter("done", t.task_done_flag(), ValueType::Bool)))
            .phrases(&[
                "de: (hake|hak) {text} ab",
                "de: (hake|hak) {text} (auf|in|bei|von) {note!} ab",
                "de: {text} abhaken",
                "de: {text} (auf|in|bei|von) {note!} abhaken",
                "de: (markiere|markier) {text} als (erledigt|abgehakt)",
                "de: {text} ist (erledigt|abgehakt)",
                "en: (tick|check|cross) off {text}",
                "en: (tick|check|cross) {text} off",
                "en: (tick|check|cross) off {text} (on|in|from) {note!}",
                "en: (tick|check|cross) {text} off (on|in|from) {note!}",
                "en: tick {text}",
                "en: mark {text} [as] done",
            ])
            .build(),
        Describe::new("task.open", t.task_open_label(), Effect::Observe)
            .description(t.task_open_description())
            .sentence(t.task_open_sentence())
            .icon("view")
            .parameter(note)
            .parameter(line)
            .phrases(&["-"])
            .build(),
    ])
}

fn names(info: &Info) -> Vec<&'static str> {
    // Words people use for the applications of the system besides its label.
    let words: &[&str] = match info.id.as_str() {
        "object-space" => &[
            "objektraum",
            "object space",
            "objekte",
            "alle objekte",
            "dateimanager",
            "file manager",
        ],
        "console" => &["konsole", "console", "terminal", "kommandozeile", "shell"],
        "monitor" => &[
            "systemmonitor",
            "system monitor",
            "monitor",
            "task manager",
            "taskmanager",
            "überwachung",
        ],
        "configuration" => &[
            "konfiguration",
            "configuration",
            "einstellungen",
            "settings",
            "preferences",
        ],
        "note" => &["notizen", "editor", "texteditor", "text editor"],
        _ => &[],
    };
    words.to_vec()
}

fn objects(t: &Texts) -> Vec<ActionDescriptor> {
    let one = object("object", t.parameter_object(), &[]);
    let several = many(one.clone());
    let to = collection("collection", t.parameter_collection());
    let name = text("name", t.parameter_name());
    let kinds = Vec::from([
        word(NOTE, t.find_notes(), &["notizen", "notes"]),
        word(
            COLLECTION,
            t.find_collections(),
            &["sammlungen", "collections"],
        ),
        word("image/*", t.find_images(), &["bilder", "images"]),
        word("text/*", t.find_texts(), &["texte", "texts"]),
        word("video/*", t.find_videos(), &["videos"]),
        word("audio/*", t.find_audio(), &["aufnahmen", "recordings"]),
    ]);
    let time = |name, label| optional(parameter(name, label, ValueType::Time));
    let version = optional(parameter(
        "version",
        t.parameter_version(),
        ValueType::Bytes,
    ));
    Vec::from([
        Describe::new("object.create_note", t.note_label(), Effect::Reversible)
            .description(t.note_description())
            .sentence(t.note_sentence())
            .icon("note")
            .returns(ValueType::Object)
            .parameter(optional(name.clone()))
            .parameter(optional(text("text", t.parameter_text())))
            .parameter(optional(to.clone()))
            .phrases(&[
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse|beginne|starte|öffne) [eine] [neue|leere] Notiz [an|auf]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse|beginne) [eine] [neue] Notiz {name} [an|auf]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse|beginne) [eine] [neue] Notiz (namens|genannt|mit dem Namen|mit dem Titel|mit der Überschrift|mit Namen|mit Titel) {name} [an|auf]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse) [eine] [neue] Notiz [namens] {name} (mit dem Inhalt|mit dem Text|mit Inhalt|mit Text) {text} [an]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse) [eine] [neue] Notiz mit dem (Namen|Titel) {name} und dem (Inhalt|Text) {text} [an]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse) [eine] [neue] Notiz (mit dem Inhalt|mit dem Text|mit Inhalt|mit Text) {text} [an]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse) [eine] [neue] Notiz [namens] {name} in [der|die|meiner|meine] Sammlung {collection} [an]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse) [eine] [neue] Notiz [namens] {name} (in|unter) {collection!} [an]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse) (in|unter) {collection!} [eine] [neue] Notiz [namens] {name} [an|auf]",
                "de: (erstelle|erstell|erzeuge|mach|mache|schreib|schreibe|lege|leg|verfasse) [eine] [neue] Notiz (in|unter) {collection!} [an]",
                "de: [erstelle|erstell|schreib|schreibe|mach|mache] [eine] [neue] Notiz : {text*}",
                "de: [erstelle|erstell|schreib|schreibe|mach|mache|lege|leg] [eine] [neue] Notiz [namens] {name} : {text*}",
                "de: (notiere|notier|merke|merk) [dir] [:] {text*}",
                "de: (schreib|schreibe) auf [:] {text*}",
                "de: [eine] neue Notiz [erstellen|anlegen|schreiben]",
                "de: [eine] neue Notiz [namens] {name} [erstellen|anlegen]",
                "de: [eine] neue Notiz (mit dem Titel|mit dem Namen|mit der Überschrift) {name} [erstellen|anlegen]",
                "de: Notiz (erstellen|anlegen|schreiben|hinzufügen)",
                "de: [eine] Notiz [namens] {name} (erstellen|anlegen|schreiben)",
                "de: [eine] Notiz [namens] {name} in {collection!} (erstellen|anlegen|schreiben)",
                "de: [eine] [neue] Notiz {name}",
                "en: (create|make|write|add|start|open) [a|an|the] [new|empty] note",
                "en: (create|make|write|add|start|new) [a] [new] note {name}",
                "en: (create|make|write|add|start) [a] [new] note (called|named|titled|with the title|with the name|with title|with name) {name}",
                "en: (create|make|write|add|start) [a] [new] note [called|named|titled] {name} (with the text|with the content|with text|with content|saying|that says) {text}",
                "en: (create|make|write|add|start) [a] [new] note (with the text|with the content|with text|with content|saying|that says) {text}",
                "en: (create|make|write|add|start) [a] [new] note [called|named|titled] {name} in [the|my] collection {collection}",
                "en: (create|make|write|add|start) [a] [new] note [called|named|titled] {name} (in|under) {collection!}",
                "en: (create|make|write|add|start) [a] [new] note (in|under) {collection!}",
                "en: [create|make|write|add|take] [a] [new] note : {text*}",
                "en: [create|make|write|add] [a] [new] note [called|named|titled] {name} : {text*}",
                "en: (write down|note down|jot down|take a note|remember) [:] {text*}",
                "en: new note",
                "en: new note (called|named|titled) {name}",
                "en: [a|another] note {name}",
            ])
            .build(),
        Describe::new("object.open", t.open_label(), Effect::Observe)
            .description(t.open_description())
            .sentence(t.open_sentence())
            .icon("view")
            .parameter(one.clone())
            .on(ANY)
            .phrases(&[
                "de: (öffne|zeige|zeig|lies|lese) {object}",
                "de: (mach|mache|ruf|rufe|schlag|schlage) {object} auf",
                "de: (sieh|schau) {object} an",
                "de: (geh|gehe|wechsle|wechsel) zu {object}",
                "de: {object} (öffnen|anzeigen|zeigen|aufmachen|ansehen|sehen|lesen)",
                "en: (open|show|view|display|read|see) {object}",
                "en: open up {object}",
                "en: (go|switch|jump) to {object}",
                "{object}",
                "de: öffne [etwas]",
                "en: open [something]",
                "de: was (steht|ist) (in|im|auf) [der|dem] [Notiz] {object}",
                "en: (what is|what's) (in|inside|on) [the|my] {object}",
                "en: what does [the|my] {object} say",
                "de: (erzähl|erzähle) (über|von) {object}",
                "de: wie sieht {object} aus",
                "en: tell [me] about {object}",
                "en: read [the] [full] content of {object}",
                "en: (what is|what's) (in|inside) [the] {object} [collection|folder]",
                "en: (show|list) [what is|what's] [the] (contents of|in) {object}",
            ])
            .build(),
        Describe::new("object.rename", t.rename_label(), Effect::Reversible)
            .description(t.rename_description())
            .sentence(t.rename_sentence())
            .icon("edit")
            .parameter(one.clone())
            .parameter(name.clone())
            .on(ANY)
            .phrases(&[
                "de: (benenne|benenn|nenne|nenn) {object} (in|zu|auf|nach) {name} um",
                "de: (benenne|benenn|nenne|nenn) {object} um (in|zu|auf|nach) {name}",
                "de: (nenne|nenn|taufe) {object} {name}",
                "de: (nenne|nenn) {object} (in Zukunft|ab jetzt|ab sofort|künftig) {name}",
                "de: {object} (in|zu|auf|nach) {name} umbenennen",
                "de: {object} umbenennen (in|zu|auf|nach) {name}",
                "de: (ändere|änder) den (Namen|Titel) (von|der|des|für) {object} (in|zu|auf) {name}",
                "de: den (Namen|Titel) (von|der|des|für) {object} (in|zu|auf) {name} ändern",
                "de: (gib|gebe) {object} den (Namen|Titel) {name}",
                "de: {object} soll {name} heißen",
                "de: {object} soll [ab jetzt] {name} heißen",
                "de: {object} heißt [ab|künftig|nun] {name}",
                "en: rename {object} (to|as|into|in) {name}",
                "en: (call|name) {object} {name}",
                "en: (change|set) the (name|title) of {object} to {name}",
                "en: give {object} the (name|title) {name}",
                "en: {object} should be (called|named) {name}",
                "de: (benenne|benenn|nenne|nenn) {object} um",
                "de: {object} umbenennen",
                "en: rename [the] {object}",
            ])
            .build(),
        Describe::new("object.set_property", t.property_label(), Effect::Reversible)
            .description(t.property_description())
            .sentence(t.property_sentence())
            .icon("configuration")
            .parameter(several.clone())
            .parameter(text("property", t.parameter_property()))
            .parameter(parameter("value", t.parameter_value(), ValueType::None))
            .phrases(&[
                "de: (setze|setz) die Eigenschaft {property} (von|bei|für) {object} auf {value}",
                "de: (setze|setz) (bei|für) {object} [die] [Eigenschaft] {property} auf {value}",
                "de: (setze|setz) {property} (von|bei|für) {object} auf {value}",
                "en: set [the] property {property} (of|on|for) {object} to {value}",
                "en: set {property} (of|on|for) {object} to {value}",
            ])
            .build(),
        Describe::new("object.tag", t.tag_label(), Effect::Reversible)
            .description(t.tag_description())
            .sentence(t.tag_sentence())
            .icon("pin")
            .parameter(several.clone())
            .parameter(text("tag", t.parameter_tag()))
            .on(ANY)
            .phrases(&[
                "de: (markiere|markier|kennzeichne|verschlagworte|tagge) {object} (mit|als) [dem Schlagwort|dem Tag] {tag}",
                "de: (gib|gebe) {object} (das|den) (Schlagwort|Tag) {tag}",
                "de: (füge|füg|hänge|häng) [an] {object} (das|den) (Schlagwort|Tag) {tag} (hinzu|an)",
                "de: (füge|füg) (das|den) (Schlagwort|Tag) {tag} (zu|bei) {object} hinzu",
                "de: {object} (mit|als) [dem Schlagwort|dem Tag] {tag} (markieren|kennzeichnen|taggen)",
                "en: tag {object} (with|as) {tag}",
                "en: (mark|label) {object} (as|with) {tag}",
                "en: (add|attach) the (tag|label) {tag} to {object}",
                "en: (add|attach) (tag|label) {tag} to {object}",
                "en: give {object} the (tag|label) {tag}",
            ])
            .build(),
        Describe::new("object.untag", t.untag_label(), Effect::Reversible)
            .description(t.untag_description())
            .sentence(t.untag_sentence())
            .icon("minus")
            .parameter(several.clone())
            .parameter(text("tag", t.parameter_tag()))
            .phrases(&[
                "de: (entferne|entfern|lösche|lösch|nimm) (das|den) (Schlagwort|Tag) {tag} (von|bei|aus) {object} [weg]",
                "de: (nimm|entferne) {object} (das|den) (Schlagwort|Tag) {tag} [weg]",
                "en: (remove|delete|take) the (tag|label) {tag} from {object}",
                "en: (remove|delete) (tag|label) {tag} from {object}",
            ])
            .build(),
        Describe::new("collection.create", t.collection_create_label(), Effect::Reversible)
            .description(t.collection_create_description())
            .sentence(t.collection_create_sentence())
            .icon("collection")
            .returns(ValueType::Object)
            .parameter(name.clone())
            .phrases(&[
                "de: (erstelle|erstell|erzeuge|lege|leg|mach|mache|beginne) [eine] [neue] (Sammlung|Ordner) [namens|genannt] {name} [an]",
                "de: (erstelle|erstell|erzeuge|lege|leg|mach|mache) [eine] [neue] Sammlung (mit dem Namen|mit dem Titel|für) {name} [an]",
                "de: [eine] [neue] Sammlung [namens] {name} (erstellen|anlegen)",
                "de: neue Sammlung [namens] {name}",
                "de: eine [neue] Sammlung [namens] {name}",
                "en: (create|make|add|start|new) [a|the] [new] (collection|folder) [called|named|titled] {name}",
                "en: (create|make|add|start) [a] [new] collection (with the name|for) {name}",
                "en: new collection [called|named] {name}",
                "en: a [new] collection [called|named] {name}",
                "de: (erstelle|erstell|erzeuge|lege|leg|mach|mache) [eine] [neue] Sammlung [an]",
                "de: neue Sammlung",
                "en: (create|make) [a] [new] collection",
                "en: new collection",
            ])
            .build(),
        Describe::new("collection.add", t.collection_add_label(), Effect::Reversible)
            .description(t.collection_add_description())
            .sentence(t.collection_add_sentence())
            .icon("plus")
            .parameter(several.clone())
            .parameter(to.clone())
            .on(ANY)
            .phrases(&[
                "de: (lege|leg|pack|packe|nimm|steck|stecke|tu|tue|sortiere|ordne|füge|füg|gib|speichere) {object} (in|zu|unter|ins|zur) {collection} [hinzu|ein|auf|ab|rein|dazu]",
                "de: (füge|füg) {object} hinzu",
                "de: (lege|leg|pack|packe|steck|stecke|tu|tue|gib) {object} (hinein|rein|dazu|darein)",
                "de: {object} (hineinlegen|dazulegen|hinzufügen)",
                "de: {object} (in|zu|unter|zur) {collection} (legen|hinzufügen|packen|aufnehmen|einsortieren|einordnen|ablegen)",
                "de: {object} gehört (in|zu|zur|nach) Sammlung {collection}",
                "de: {object} gehört (in|zu|zur) die Sammlung {collection}",
                "de: (füge|füg) {collection!} {object} hinzu",
                "en: (add|put|place|file|sort|include|save) {object} (to|in|into|under) {collection}",
                "en: {object} belongs (to|in) the collection {collection}",
                "de: (lege|leg|pack|packe|steck|stecke|tu|tue) {object} in eine Sammlung",
                "en: (add|put) {object} (to|into) a collection",
            ])
            .build(),
        Describe::new("collection.move", t.collection_move_label(), Effect::Reversible)
            .description(t.collection_move_description())
            .sentence(t.collection_move_sentence())
            .icon("arrow-right")
            .parameter(several.clone())
            .parameter(to)
            .parameter(optional(object("from", t.parameter_from(), &[COLLECTION])))
            .phrases(&[
                "de: (verschiebe|verschieb|bewege|räume|räum|bring|bringe|schieb|schiebe) {object} (in|nach|zu|ins|zur) {collection}",
                "de: (verschiebe|verschieb|bewege|räume|räum|bring|bringe|schieb|schiebe) {object} (von|aus) {from!} (in|nach|zu|zur) {collection}",
                "de: {object} (in|nach|zu|zur) {collection} (verschieben|bewegen|räumen)",
                "de: {object} (von|aus) {from!} (in|nach|zu|zur) {collection} (verschieben|bewegen|räumen)",
                "en: move {object} (to|into|in|over to) {collection}",
                "en: move {object} (from|out of) {from!} (to|into|in) {collection}",
            ])
            .build(),
        Describe::new("collection.remove", t.collection_remove_label(), Effect::Reversible)
            .description(t.collection_remove_description())
            .sentence(t.collection_remove_sentence())
            .icon("minus")
            .parameter(several.clone())
            .parameter(object("collection", t.parameter_collection(), &[COLLECTION]))
            .phrases(&[
                "de: (entferne|entfern|nimm|hole|hol|wirf) {object} (aus|von) {collection!} [heraus|raus]",
                "de: {object} (aus|von) {collection!} (entfernen|herausnehmen|rausnehmen|nehmen)",
                "de: {object} gehört nicht (in|zu) {collection!}",
                "en: (remove|take) {object} (from|out of) {collection!}",
            ])
            .build(),
        Describe::new("object.relate", t.relate_label(), Effect::Reversible)
            .description(t.relate_description())
            .sentence(t.relate_sentence())
            .icon("relation")
            .parameter(one.clone())
            .parameter(object("target", t.parameter_target(), &[]))
            .parameter(optional(text("relation", t.parameter_relation())))
            .phrases(&[
                "de: (verbinde|verknüpfe|verknüpf|verlinke|verlink) {object} mit {target}",
                "de: (stelle|stell|erstelle) eine (Beziehung|Verbindung|Verknüpfung) zwischen {object} und {target} [her]",
                "de: {object} mit {target} (verbinden|verknüpfen|verlinken)",
                "de: {object} (handelt von|bezieht sich auf|hat mit) {target} [zu tun]",
                "en: (link|connect|relate|associate) {object} (to|with|and) {target}",
                "en: (create|make|add) a (relation|link|connection) between {object} and {target}",
            ])
            .build(),
        Describe::new("object.unrelate", t.unrelate_label(), Effect::Reversible)
            .description(t.unrelate_description())
            .sentence(t.unrelate_sentence())
            .icon("isolation")
            .parameter(one.clone())
            .parameter(object("target", t.parameter_target(), &[]))
            .parameter(optional(text("relation", t.parameter_relation())))
            .phrases(&[
                "de: (trenne|trenn|löse|lös) {object} von {target}",
                "de: (entferne|lösche|löse|trenne) die (Beziehung|Verbindung|Verknüpfung) zwischen {object} und {target}",
                "en: (unlink|disconnect|separate) {object} (from|and) {target}",
                "en: (remove|delete|break) the (relation|link|connection) between {object} and {target}",
            ])
            .build(),
        Describe::new("object.discard", t.discard_label(), Effect::Reversible)
            .description(t.discard_description())
            .sentence(t.discard_sentence())
            .icon("recovery")
            .parameter(several.clone())
            .on(ANY)
            .phrases(&[
                "de: (lösche|lösch|entferne|entfern|verwirf|vernichte|beseitige) {object}",
                "de: (wirf|werfe|schmeiß|schmeiße) {object} weg",
                "de: {object} (löschen|entfernen|wegwerfen|verwerfen|beseitigen)",
                "de: (verschiebe|verschieb|lege|leg|wirf|bewege|pack|packe) {object} (in die Wiederherstellung|in den Papierkorb)",
                "de: {object} (kann|soll|muss) weg",
                "de: weg mit {object}",
                "en: (delete|remove|discard|trash) {object}",
                "en: throw {object} away",
                "en: (throw away|get rid of) {object}",
                "en: (move|put) {object} (to|into|in) [the] (recovery|trash|bin)",
                "de: (lösche|entferne) [etwas]",
                "de: [etwas] löschen",
                "en: (delete|remove) [something]",
            ])
            .build(),
        Describe::new("object.erase", t.erase_label(), Effect::Irreversible)
            .description(t.erase_description())
            .sentence(t.erase_sentence())
            .icon("warning")
            .parameter(several.clone())
            .phrases(&[
                "de: (lösche|lösch|entferne|entfern|vernichte) {object~} (endgültig|dauerhaft|unwiderruflich|für immer|permanent|komplett)",
                "de: {object~} (endgültig|dauerhaft|unwiderruflich|für immer|permanent|komplett) (löschen|entfernen|vernichten)",
                "de: (lösche|lösch|entferne) (endgültig|dauerhaft|für immer) {object~}",
                "de: (leere|leer) (die Wiederherstellung|den Papierkorb) {object=recovery}",
                "de: (Wiederherstellung|Papierkorb) leeren {object=recovery}",
                "en: (delete|erase|remove|destroy) {object~} (permanently|forever|for good|completely)",
                "en: permanently (delete|erase|remove|destroy) {object~}",
                "en: erase {object~}",
                "en: empty [the] (trash|recovery|bin) {object=recovery}",
            ])
            .build(),
        Describe::new("object.recover", t.recover_label(), Effect::Reversible)
            .description(t.recover_description())
            .sentence(t.recover_sentence())
            .icon("restore")
            .parameter(several.clone())
            .phrases(&[
                "de: (stelle|stell) {object^} wieder her",
                "de: (hole|hol|bring|bringe) {object^} [aus der Wiederherstellung|aus dem Papierkorb] (zurück|wieder zurück|wieder)",
                "de: {object^} (wiederherstellen|zurückholen|retten)",
                "de: (rette|rett|reaktiviere) {object^}",
                "en: (restore|recover|undelete|rescue) {object^}",
                "en: (bring|get) back {object^}",
                "en: (bring|get) {object^} back",
            ])
            .build(),
        Describe::new("object.append", t.append_label(), Effect::Reversible)
            .description(t.append_description())
            .sentence(t.append_sentence())
            .icon("edit")
            .on(&["text/*"])
            .parameter(object("object", t.parameter_object(), &["text/*"]))
            .parameter(text("text", t.parameter_text()))
            .phrases(&[
                "de: (schreib|schreibe|notiere|notier|setze|setz|trage|trag|pack|packe) {text} (auf|in|unter) {object!} [ein|dazu|drauf]",
                "de: (füge|füg|ergänze|ergänz|schreib|schreibe) {text} (zu|zur|zum|in|auf|bei) {object!} (hinzu|an|ein|dazu)",
                "de: (füge|füg) (zu|zur|zum|bei) {object!} den Text {text} (hinzu|an|ein)",
                "de: (schreib|schreibe|ergänze|ergänz) (in|auf|unter|bei) {object!} : {text*}",
                "de: (ergänze|ergänz) {object!} um {text}",
                "de: {text} (auf|in) {object!} (schreiben|setzen)",
                "en: (add|append|write|put) {text} (to|on|in|into) {object!}",
                "en: (add|append|write) (to|on|in) {object!} : {text*}",
                "de: (schreib|schreibe|notiere) (in|auf) [die|der] [Notiz] {object!} [,] dass {text*}",
                "en: (write|note) (in|to|on) [the] {object!} [,] that {text*}",
                "de: (schreib|schreibe) [unten] in [die|der] [Notiz] {object!} [noch] {text} [hinzu|rein]",
                "de: (schreib|schreibe) in [den|die] {object!} ein [,] dass {text*}",
                "en: add (to|in) [the] {object!} [,] that {text*}",
            ])
            .build(),
        Describe::new("object.duplicate", t.duplicate_label(), Effect::Reversible)
            .description(t.duplicate_description())
            .sentence(t.duplicate_sentence())
            .icon("plus")
            .returns(ValueType::Object)
            .parameter(one.clone())
            .parameter(optional(name.clone()))
            .on(ANY)
            .phrases(&[
                "de: (dupliziere|duplizier|kopiere|kopier|verdopple|klone) {object}",
                "de: (dupliziere|duplizier|kopiere|kopier|klone) {object} (als|namens|unter dem Namen) {name}",
                "de: (mach|mache|erstelle|erstell|erzeuge) [eine] (Kopie|Duplikat) (von|der|des) {object}",
                "de: {object} (duplizieren|kopieren|klonen)",
                "en: (duplicate|copy|clone) {object}",
                "en: (duplicate|copy|clone) {object} (as|to|named) {name}",
                "en: (make|create) [a] (copy|duplicate) of {object}",
            ])
            .build(),
        Describe::new("object.restore_version", t.version_label(), Effect::Reversible)
            .description(t.version_description())
            .sentence(t.version_sentence())
            .icon("version")
            .parameter(one.clone())
            .parameter(version.clone())
            .parameter(time("at", t.parameter_at()))
            .phrases(&[
                "de: (stelle|stell|hole|hol) (die|eine) (vorige|vorherige|letzte|frühere|ältere|alte|vorletzte) Version (von|der|des) {object} (wieder her|zurück|her)",
                "de: (vorige|vorherige|letzte|frühere|alte) Version (von|der|des) {object} (wiederherstellen|zurückholen)",
                "de: (setze|setz) {object} auf (die|eine) (vorige|vorherige|letzte|frühere|alte) Version zurück",
                "de: {object} auf (die|eine) (vorige|vorherige|letzte|frühere|alte) Version zurücksetzen",
                "de: (setze|setz) {object} (auf den Stand|auf die Version|auf) {at} zurück",
                "de: {object} (auf den Stand|auf die Version|auf) {at} zurücksetzen",
                "de: (stelle|stell) (die Version|den Stand) {at} von {object} wieder her",
                "de: (stelle|stell) {object} (in der Version|mit dem Stand) {at} wieder her",
                "en: (restore|recover|go back to|bring back) (the|an) (previous|last|earlier|older|old) version of {object}",
                "en: (revert|reset|roll back) {object}",
                "en: (revert|reset|roll back|restore) {object} to (the|its) (previous|last|earlier|old) version",
                "en: (revert|reset|roll back) {object} to [the state] {at}",
                "en: restore the (version|state) of {object} {at}",
                "en: restore the (version|state) {at} of {object}",
            ])
            .build(),
        Describe::new("object.branch", t.branch_label(), Effect::Reversible)
            .description(t.branch_description())
            .sentence(t.branch_sentence())
            .icon("branch")
            .parameter(one.clone())
            .parameter(name.clone())
            .parameter(version)
            .phrases(&[
                "de: (erstelle|erstell|starte|beginne|lege|leg|mach|mache) [einen] [neuen] Zweig {name} (von|für|aus|bei|an|in) {object} [an]",
                "de: (erstelle|erstell|starte|beginne|lege|leg|mach|mache) (von|für|aus|bei|in) {object} [einen] [neuen] Zweig [namens] {name} [an]",
                "de: (verzweige|verzweig) {object} (als|in|zu|mit dem Namen) {name}",
                "de: Zweig {name} (von|für|bei) {object} (erstellen|anlegen)",
                "en: (create|start|make|add) [a] [new] branch [called|named] {name} (of|for|from|on|in) {object}",
                "en: branch {object} (as|to|into) {name}",
                "en: branch off {name} from {object}",
            ])
            .build(),
        Describe::new("object.switch_branch", t.switch_label(), Effect::Reversible)
            .description(t.switch_description())
            .sentence(t.switch_sentence())
            .icon("branch")
            .parameter(one)
            .parameter(name)
            .phrases(&[
                "de: (wechsle|wechsel|schalte) [bei|in] {object} (zum|zu|auf den|in den|zu dem) Zweig {name} [um]",
                "de: (wechsle|wechsel) (zum|in den|auf den) Zweig {name} (von|bei|in) {object}",
                "de: (wechsle|wechsel) (zum|in den|auf den) Zweig {name}",
                "en: switch {object} to [the] branch {name}",
                "en: switch to [the] branch {name} (of|in|on) {object}",
                "en: switch to [the] branch {name}",
            ])
            .build(),
        Describe::new("object.find", t.find_label(), Effect::Observe)
            .description(t.find_description())
            .sentence(t.find_sentence())
            .icon("discovery")
            .returns(ValueType::List)
            .parameter(optional(text("text", t.parameter_text())))
            .parameter(optional(chosen(
                "kind",
                t.parameter_kind(),
                ValueType::Text,
                kinds,
            )))
            .parameter(optional(object(
                "collection",
                t.parameter_collection(),
                &[COLLECTION],
            )))
            .parameter(optional(text("tag", t.parameter_tag())))
            .parameter(time("from", t.parameter_after()))
            .parameter(time("to", t.parameter_before()))
            .parameter(optional(parameter(
                "recovery",
                t.parameter_recovery(),
                ValueType::Bool,
            )))
            .parameter(optional(parameter(
                "limit",
                t.parameter_limit(),
                ValueType::Int,
            )))
            // The result of conditions a search cannot say, worked out when
            // the plan was made.
            .parameter(optional(several))
            .phrases(&[
                "de: (suche|such|finde|find) [nach] {?}",
                "de: (zeige|zeig|liste) {?} [auf|an]",
                "de: (welche|was für) {?} (gibt es|habe ich|sind da)",
                "de: was habe ich {?!}",
                "de: was habe ich {?!} (gemacht|getan|bearbeitet|geschrieben|angelegt|erstellt)",
                "de: woran habe ich {?!} gearbeitet",
                "de: welche {kind} (gibt es|habe ich|liegen|sind) in {collection!}",
                "de: welche {kind} habe ich {?!}",
                "en: (which|what) {kind} (are|do i have) in [the] {collection!} [collection|folder]",
                "en: (which|what) {kind} did i (write|create|make|change|edit) {?!}",
                "de: (zeige|zeig|suche|such|finde) was ich {?!} [habe]",
                "de: (gibt es|habe ich) {?!}",
                "de: was (ist|liegt|gibt es) {?!}",
                "de: wo (ist|sind|liegt|liegen) {?}",
                "de: {?} (suchen|finden|anzeigen|zeigen|auflisten)",
                "de: (suche|such|finde) in {collection!} nach {text}",
                "en: (search|look) [for] {?}",
                "en: (find|show|list|display) {?}",
                "en: (which|what) {?} (are there|do i have|exist)",
                "en: (are there|do i have) [any] {?!}",
                "en: (show|find) what i {?!}",
                "en: what did i (write|create|make|change|edit|do) {?!}",
                "en: (what is|what's) {?!}",
                "en: where (is|are) {?}",
                "en: search {collection!} for {text}",
                "en: search in {collection!} for {text}",
                "{?!}",
                "de: (zeige|zeig) [,] was sich {?!} geändert hat",
                "de: was hat sich {?!} geändert",
                "de: was ist {?!} neu",
                "en: (show|find) [me] what [has] changed {?!}",
                "en: what [has] changed {?!}",
            ])
            .build(),
        Describe::new("store.snapshot", t.snapshot_label(), Effect::Reversible)
            .description(t.snapshot_description())
            .sentence(t.snapshot_sentence())
            .icon("snapshot")
            .parameter(optional(text("name", t.parameter_name())))
            .phrases(&[
                "de: (erstelle|erstell|mach|mache|lege|leg|nimm) [einen] [neuen] (Schnappschuss|Snapshot|Sicherungspunkt) [an|auf]",
                "de: (erstelle|erstell|mach|mache|lege|leg|nimm) [einen] [neuen] (Schnappschuss|Snapshot|Sicherungspunkt) [namens] {name} [an|auf]",
                "de: (erstelle|erstell|mach|mache|lege|leg) [einen] [neuen] (Schnappschuss|Snapshot|Sicherungspunkt) mit dem Namen {name} [an]",
                "de: (Schnappschuss|Snapshot|Sicherungspunkt) (erstellen|anlegen|machen)",
                "de: (sichere|sicher|speichere) [den] [aktuellen|jetzigen] (Stand|Zustand)",
                "en: (create|take|make) [a] [new] snapshot",
                "en: (create|take|make) [a] [new] snapshot [called|named] {name}",
                "en: (save|keep) the current state",
            ])
            .build(),
        Describe::new("store.verify", t.verify_label(), Effect::Observe)
            .description(t.verify_description())
            .sentence(t.verify_sentence())
            .icon("storage")
            .returns(ValueType::Int)
            .phrases(&[
                "de: (prüfe|prüf|überprüfe|überprüf|teste|kontrolliere) [den] (Speicher|Objektspeicher|Datenspeicher)",
                "de: (prüfe|prüf|überprüfe|überprüf|teste|kontrolliere) [alle|meine|die] Daten",
                "de: [den] (Speicher|Objektspeicher) (prüfen|überprüfen|kontrollieren)",
                "de: [alle] Daten (prüfen|überprüfen|kontrollieren)",
                "de: sind [alle] [meine|die] Daten (in Ordnung|unversehrt|heil|intakt|okay)",
                "en: (check|verify|test) [the] [object] (store|storage)",
                "en: (check|verify|test) [all] [my|the] data",
                "en: (is|are) [all] my data (ok|okay|intact|fine|safe)",
            ])
            .build(),
        // Irreversible for a call that would replace files, see `export`.
        Describe::new("exchange.export", t.export_label(), Effect::Reversible)
            .description(t.export_description())
            .sentence(t.export_sentence())
            .icon("export")
            .returns(ValueType::None)
            .on(ANY)
            .parameter(many(object("object", t.parameter_object(), &[])))
            // Set by the action service: the files the question has named.
            .parameter(optional(parameter(
                "replace",
                t.parameter_files(),
                ValueType::Bytes,
            )))
            .phrases(&[
                "de: (exportiere|exportier) {object}",
                "de: {object} exportieren",
                "de: (exportiere|exportier) {object} (in den|nach) (Austauschordner|PC)",
                "de: {object} (in den|nach) (Austauschordner|PC) exportieren",
                "de: (exportiere|exportier) {object} (auf den|zum) PC",
                "en: export {object}",
                "en: export {object} to [the] [exchange|shared] (folder|PC)",
            ])
            .build(),
        // What is shown before it runs is written from what the folder holds.
        Describe::new("exchange.import", t.import_label(), Effect::Reversible)
            .description(t.import_description())
            .sentence(t.import_sentence())
            .icon("import")
            .returns(ValueType::List)
            .parameter(optional(chosen(
                "kind",
                t.parameter_kind(),
                ValueType::Text,
                Vec::from([
                    word(
                        "all",
                        t.import_all(),
                        &["alles", "dateien", "datei", "everything", "files", "file"],
                    ),
                    word(
                        "pictures",
                        t.import_pictures(),
                        &["bilder", "bild", "fotos", "foto", "pictures", "picture", "photos", "photo", "images", "image"],
                    ),
                    word(
                        "texts",
                        t.import_texts(),
                        &["texte", "text", "textdateien", "texts", "text files"],
                    ),
                ]),
            )))
            .parameter(optional(many(text("files", t.parameter_files()))))
            // The same for more files than a message can name.
            .parameter(optional(parameter(
                "marks",
                t.parameter_files(),
                ValueType::Bytes,
            )))
            .parameter(optional(collection("collection", t.parameter_collection())))
            .phrases(&[
                "de: (importiere|importier) [alle] [die|meine] {kind}",
                "de: (importiere|importier) [alle] [die|meine] {kind} in {collection}",
                "de: (importiere|importier) [alle] [die|meine] {kind} (aus dem|vom) (Austauschordner|PC)",
                "de: [alle] [die|meine] {kind} importieren",
                "de: [alle] [die|meine] {kind} (aus dem|vom) (Austauschordner|PC) (importieren|holen)",
                "de: (importiere|importier) [den] Austauschordner",
                "de: (hole|hol) [alle] [die|meine] {kind} (aus dem|vom) (Austauschordner|PC)",
                "en: import [all] [the|my] {kind}",
                "en: import [all] [the|my] {kind} into {collection}",
                "en: (import|get) [all] [the|my] {kind} from the [exchange|shared] (folder|PC)",
                "en: import the (exchange|shared) folder",
            ])
            .build(),
    ])
}

/// Whether an id is reserved for the system.
pub fn is_reserved(id: &str) -> bool {
    RESERVED.iter().any(|prefix| id.starts_with(prefix))
}

/// `noun.verb` in small letters.
pub fn is_id(id: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'-')
    };
    id.len() <= 64 && matches!(id.split_once('.'), Some((noun, verb)) if part(noun) && part(verb))
}

/// Music. Nothing of it changes what is stored.
fn media(t: &Texts) -> Vec<ActionDescriptor> {
    Vec::from([
        Describe::new("media.play", t.media_play_label(), Effect::Observe)
            .description(t.media_play_description())
            .sentence(t.media_play_sentence())
            .icon("play")
            .parameter(object("object", t.parameter_object(), &["audio/*"]))
            .on(&["audio/*"])
            .phrases(&[
                "de: (spiele|spiel) {object} [ab|vor]",
                "de: (höre|hör) {object} [an]",
                "de: {object} (abspielen|vorspielen|anhören)",
                "en: play {object}",
                "en: (listen to|put on) {object}",
            ])
            .build(),
        Describe::new("media.pause", t.media_pause_label(), Effect::Observe)
            .description(t.media_pause_description())
            .sentence(t.media_pause_sentence())
            .icon("pause")
            .phrases(&[
                "de: pause",
                "de: (pausiere|pausier) [die] [Musik|Wiedergabe]",
                "de: (halte|halt) [die] (Musik|Wiedergabe) an",
                "de: (stoppe|stopp|stop) [die] (Musik|Wiedergabe)",
                "de: [die] (Musik|Wiedergabe) (pausieren|anhalten|stoppen|aus)",
                "en: pause [the] [music|playback]",
                "en: (stop|halt) [the] (music|playback)",
            ])
            .build(),
        Describe::new("media.resume", t.media_resume_label(), Effect::Observe)
            .description(t.media_resume_description())
            .sentence(t.media_resume_sentence())
            .icon("play")
            .phrases(&[
                "de: (weiterspielen|weiterhören)",
                "de: (spiele|spiel) weiter",
                "de: [die] (Musik|Wiedergabe) (weiter|fortsetzen|weiterspielen)",
                "de: (setze|setz) [die] (Musik|Wiedergabe) fort",
                "en: resume [the] [music|playback]",
                "en: continue [the] (music|playback)",
                "en: continue playing",
            ])
            .build(),
    ])
}
