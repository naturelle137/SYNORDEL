//! The interface with a played system. Pictures land in `build/monitor`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use synordel_appkit::contracts::components::components::{
    ComponentError, GrantInfo, Info, State, System,
};
use synordel_appkit::contracts::manifest::{ComponentSpec, GrantKind, GrantSpec, Restart};
use synordel_appkit::contracts::network::{
    ControlError, OpenConnection, Protocol, Reached, Refusal, Refused, Target, Usage as Net,
};
use synordel_appkit::contracts::storage::object_store::Stats;
use synordel_appkit::testing::save;
use synordel_appkit::ui::testing::{Setup, Stage};
use synordel_appkit::{Connections, Recovery};
use synordel_i18n::Language;
use synordel_idl::CallError;
use synordel_monitor::Monitor;
use synordel_monitor::model::{PlaceKind, Sample, Storage, Usage};
use synordel_monitor::source::{Answer, Event, NetworkProblem, Problem, Report, Source, Traffic};

/// id, label, icon, application, uses (component or permission), megabytes
type Part = (
    &'static str,
    &'static str,
    &'static str,
    bool,
    &'static [(&'static str, &'static str)],
    u64,
);

const PARTS: [Part; 12] = [
    (
        "init",
        "Komponentenverwaltung",
        "component",
        false,
        &[("", "Alle Rechte des Kernels verteilen")],
        3,
    ),
    (
        "pci",
        "Gerätebus",
        "component",
        false,
        &[("", "Geräte an Treiber vergeben")],
        12,
    ),
    (
        "display",
        "Bildschirm",
        "monitor",
        false,
        &[
            ("", "Das Bild auf dem Bildschirm ändern"),
            ("", "Ins Systemprotokoll schreiben"),
        ],
        5,
    ),
    (
        "nvme",
        "Laufwerk",
        "storage",
        false,
        &[
            ("pci", "Das Laufwerk ansprechen"),
            ("", "Ins Systemprotokoll schreiben"),
        ],
        4,
    ),
    (
        "storage",
        "Speicherdienst",
        "storage",
        false,
        &[
            ("nvme", "Daten auf dem Laufwerk lesen und schreiben"),
            ("", "Ins Systemprotokoll schreiben"),
        ],
        31,
    ),
    (
        "settings",
        "Konfiguration",
        "configuration",
        false,
        &[("storage", "Einstellungen als Objekt speichern")],
        6,
    ),
    (
        "actions",
        "Aktionen",
        "action",
        false,
        &[
            ("storage", "Objekte ändern"),
            ("settings", "Einstellungen ändern"),
            ("init", "Anwendungen starten"),
        ],
        9,
    ),
    (
        "intent",
        "Absicht",
        "intent",
        false,
        &[("actions", "Aktionen vorschlagen und ausführen")],
        8,
    ),
    (
        "compositor",
        "Oberfläche",
        "view",
        false,
        &[
            ("display", "Bilder zeigen"),
            ("settings", "Erscheinungsbild lesen"),
        ],
        78,
    ),
    (
        "shell",
        "Schreibfläche",
        "object-space",
        false,
        &[
            ("compositor", "Leisten und Fenster verwalten"),
            ("actions", "Aktionen ausführen"),
            ("intent", "Absichten verstehen"),
            ("storage", "Objekte anzeigen"),
            ("init", "Anwendungen starten"),
            ("", "Schriften lesen"),
        ],
        41,
    ),
    (
        "note",
        "Notizen",
        "note",
        true,
        &[
            ("compositor", "Fenster anzeigen"),
            ("storage", "Die gewählte Notiz lesen und ändern"),
            ("", "Schriften lesen"),
            ("", "Ins Systemprotokoll schreiben"),
        ],
        22,
    ),
    (
        "monitor",
        "System",
        "component",
        true,
        &[
            ("compositor", "Fenster anzeigen"),
            ("init", "Komponenten beenden und starten"),
            ("storage", "Belegung des Objektspeichers lesen"),
            ("", "Schriften lesen"),
            ("", "Kennzahlen des Systems lesen"),
        ],
        24,
    ),
];

fn specs() -> Vec<ComponentSpec> {
    let spec = |part: &Part| ComponentSpec {
        id: part.0.into(),
        application: part.3,
        restart: if part.3 {
            Restart::Never
        } else {
            Restart::Always
        },
        grants: part
            .4
            .iter()
            .map(|(provider, sentence)| GrantSpec {
                name: (*sentence).into(),
                kind: if provider.is_empty() {
                    GrantKind::Authority
                } else {
                    GrantKind::Service
                },
                provider: (*provider).into(),
                contract: String::new(),
                mask: 0,
                description_de: (*sentence).into(),
                description_en: (*sentence).into(),
                hosts: Vec::new(),
            })
            .collect(),
        ..Default::default()
    };
    PARTS.iter().map(spec).collect()
}

#[derive(Default)]
struct Played {
    report: RefCell<Option<Report>>,
    log: RefCell<Vec<String>>,
    asked: RefCell<Vec<String>>,
    /// Changes the test has made to components.
    undeclared: std::cell::Cell<bool>,
    states: RefCell<BTreeMap<&'static str, (State, u32)>>,
}

impl Played {
    fn sample(&self, second: u64) -> Sample {
        let wave = |i: usize| 0.5 + 0.5 * ((second as f64 * 0.31 + i as f64 * 1.7).sin());
        let mut usage = BTreeMap::new();
        let states = self.states.borrow();
        let info = |(i, part): (usize, &Part)| {
            let (state, restarts) = states.get(part.0).copied().unwrap_or((State::Running, 0));
            // The integral of a wave keeps the counter growing.
            let load = [0.4, 0.1, 6.0, 1.2, 2.0, 0.1, 0.3, 0.2, 14.0, 5.0, 1.5, 2.5][i];
            let busy: f64 = (0..second)
                .map(|s| load * 1e7 * (0.6 + 0.4 * (s as f64 * 0.4 + i as f64).sin()))
                .sum();
            Info {
                id: part.0.into(),
                label: part.1.into(),
                icon: part.2.into(),
                application: part.3,
                state,
                instances: 1,
                restarts,
                memory: if state == State::Stopped {
                    0
                } else {
                    part.5 << 20
                },
                memory_limit: if i == 0 {
                    0
                } else {
                    (part.5 * 2).next_power_of_two() << 20
                },
                cpu_ns: busy as u64,
                grants: part
                    .4
                    .iter()
                    .map(|(_, sentence)| GrantInfo {
                        name: (*sentence).into(),
                        description: (*sentence).into(),
                    })
                    .collect(),
                opens: vec![],
            }
        };
        let components: Vec<Info> = PARTS.iter().enumerate().map(info).collect();
        for (i, part) in PARTS.iter().enumerate() {
            let messages = second * (30 + 90 * i as u64);
            usage.insert(
                part.0.to_string(),
                Usage {
                    messages,
                    threads: 1 + i as u32 % 4,
                },
            );
        }
        Sample {
            at: Duration::from_secs(second),
            components,
            system: System {
                generation: 12,
                processors: 4,
                cpu_busy_ns: (0..4)
                    .map(|i| (second as f64 * 1e8 + 2e8 * wave(i)) as u64 * 2)
                    .collect(),
                memory_total: 4 << 30,
                memory_free: (3 << 30) + ((wave(9) * 9e7) as u64),
                version: "0.1.0".into(),
                commit: "a3f3035c1b2d".into(),
                ..Default::default()
            },
            usage,
            messages: second * 8400 + (wave(3) * 3000.0) as u64,
        }
    }

    fn send(&self, second: u64) {
        let report = self.report.borrow().clone().expect("somebody watches");
        report(Event::Sample(Rc::new(self.sample(second))));
    }
}

/// `Rc` in front, so that the test keeps it.
struct Handle(Rc<Played>);

impl Source for Handle {
    fn watch(&self, _: Language, report: Report) -> Answer<()> {
        self.0.report.replace(Some(report.clone()));
        for second in 1..75 {
            self.0.send(second);
        }
        report(Event::Storage(Storage {
            stats: Stats {
                objects: 1284,
                versions: 9310,
                chunks: 20_000,
                capacity: 64_000_000_000,
                used: 4_240_000_000,
                deduplicated: 1_310_000_000,
                generation: 88,
            },
            medium: Some(PlaceKind::Disk),
        }));
        Box::pin(std::future::pending())
    }

    fn log(&self) -> Answer<Option<Vec<String>>> {
        let lines = self.0.log.borrow().clone();
        Box::pin(async move { Some(lines) })
    }

    fn restart(&self, id: &str) -> Answer<Result<(), Problem>> {
        self.0.asked.borrow_mut().push(format!("restart {id}"));
        Box::pin(async { Ok(()) })
    }

    fn end_connection(&self, id: u64) -> Answer<Result<(), NetworkProblem>> {
        self.0
            .asked
            .borrow_mut()
            .push(format!("end connection {id}"));
        Box::pin(async { Ok(()) })
    }

    fn set_blocked(&self, id: &str, blocked: bool) -> Answer<Result<(), NetworkProblem>> {
        self.0
            .asked
            .borrow_mut()
            .push(format!("block {id} {blocked}"));
        let result = match id {
            "storage" => Err(CallError::Service(ControlError::Storage)),
            _ => Ok(()),
        };
        Box::pin(async move { result })
    }

    fn end(&self, id: &str) -> Answer<Result<Recovery, Problem>> {
        self.0.asked.borrow_mut().push(format!("end {id}"));
        let result = match id {
            "note" => Ok(Recovery::Stopped),
            "pci" => Err(CallError::Service(ComponentError::Denied)),
            _ => Ok(Recovery::Back(Duration::from_micros(420))),
        };
        Box::pin(async move { result })
    }

    fn declared(&self) -> Rc<Vec<ComponentSpec>> {
        Rc::new(if self.0.undeclared.get() {
            vec![]
        } else {
            specs()
        })
    }
}

fn log_lines() -> Vec<String> {
    let mut lines: Vec<String> = [
        "[    0.000000] core: Synordel Core 0.1.0, generation 12",
        "[    0.031056] core: smp: 4 processors",
        "[    0.135048] pci: info synordel_pci::service: 00:04.0 1234:1111 03.00.00, 00:1f.0 8086:2918 06.01.00, 00:1f.2 8086:2922 01.06.01, 00:1f.3 8086:2930 0c.05.00",
        "[    0.139936] display: info synordel_display_gop: 1280 x 800 pixels",
        "[    0.140815] init: info synordel_init::host: synordel: ready pci",
        "[   12.500100] init: warn synordel_init::supervisor: display ended with code 1",
        "[   12.500400] init: info synordel_init::host: synordel: ready display",
        "[   30.000001] core: fault: domain \"note\" (77) thread \"main\": page fault reading address 0x0",
    ]
    .map(String::from)
    .to_vec();
    for i in 0..60 {
        lines.push(format!(
            "[   {}.000000] storage: info synordel_storage::service: generation {}",
            31 + i,
            88 + i
        ));
    }
    lines
}

fn stage(setup: Setup) -> (Stage<Monitor>, Rc<Played>) {
    let played = Rc::new(Played::default());
    played.log.replace(log_lines());
    let app = Monitor::new(Rc::new(Handle(played.clone())), Connections::default());
    let mut stage = Stage::new(app, setup);
    stage.rest();
    (stage, played)
}

fn setup(width: i32, height: i32) -> Setup {
    Setup {
        width,
        height,
        ..Setup::default()
    }
}

fn picture(stage: &Stage<Monitor>, name: &str) {
    save(stage.image(), "monitor", name);
}

#[test]
fn components_with_states_and_details() {
    let (mut stage, played) = stage(setup(1080, 700));
    let outline = stage.outline();
    for text in [
        "Komponentenverwaltung",
        "Speicherdienst",
        "4 Kerne",
        "von 4,0",
    ] {
        assert!(outline.contains(text), "{text} is missing in\n{outline}");
    }
    stage.click("Speicherdienst");
    picture(&stage, "components");
    let outline = stage.outline();
    assert!(outline.contains("Daten auf dem Laufwerk lesen und schreiben"));
    // A crash without the user.
    played
        .states
        .borrow_mut()
        .insert("storage", (State::Running, 1));
    played.send(75);
    stage.rest();
    let sentence = "„Speicherdienst“ ist abgestürzt und läuft wieder.";
    assert!(stage.outline().contains(sentence));
    picture(&stage, "crashed");
    assert!(stage.repaint_error().0 <= 2);
}

#[test]
fn ending_a_driver_says_what_happened() {
    let (mut stage, played) = stage(setup(1000, 650));
    stage.click("Bildschirm");
    stage.click("Beenden");
    stage.rest();
    assert_eq!(*played.asked.borrow(), ["end display"]);
    let sentence =
        "„Bildschirm“ wurde beendet und war nach 0,4 ms wieder da. Alles andere lief weiter.";
    assert!(stage.outline().contains(sentence), "{}", stage.outline());
    picture(&stage, "ended");
    // The sample that shows the restart comes after the answer.
    played
        .states
        .borrow_mut()
        .insert("display", (State::Running, 1));
    played.send(75);
    stage.rest();
    assert!(!stage.outline().contains("ist abgestürzt"));
    // The refusal of another one is a sentence, too.
    stage.click("Gerätebus");
    stage.click("Beenden");
    stage.rest();
    assert!(
        stage
            .outline()
            .contains("Das ist bei dieser Komponente nicht möglich.")
    );
}

#[test]
fn applications_are_ended_after_a_question() {
    let (mut stage, played) = stage(setup(1000, 650));
    stage.click("Notizen");
    stage.click("Beenden");
    stage.rest();
    picture(&stage, "question");
    stage.keys("Escape");
    assert!(played.asked.borrow().is_empty());
    stage.click("Beenden");
    stage.rest();
    stage.keys("Tab");
    stage.keys("Enter");
    stage.rest();
    assert_eq!(*played.asked.borrow(), ["end note"]);
    assert!(
        stage
            .outline()
            .contains("„Notizen“ wurde beendet. Alles andere läuft weiter.")
    );
}

#[test]
fn the_component_manager_cannot_be_ended() {
    let (mut stage, played) = stage(setup(1000, 650));
    stage.click("Komponentenverwaltung");
    let outline = stage.outline();
    assert!(
        outline.contains("Button \"Beenden\" (disabled)"),
        "{outline}"
    );
    assert!(outline.contains("Button \"Neu starten\" (disabled)"));
    stage.keys("Ctrl+E");
    stage.keys("Ctrl+R");
    assert!(played.asked.borrow().is_empty());
}

#[test]
fn a_component_is_ended_by_keyboard_alone() {
    let (mut stage, played) = stage(setup(1000, 650));
    stage.type_text("bild");
    stage.keys("Ctrl+E");
    stage.rest();
    stage.type_text("daten");
    assert_eq!(*played.asked.borrow(), ["end display"]);
}

#[test]
fn accesses_lead_from_one_component_to_the_next() {
    let (mut stage, _) = stage(setup(1000, 650));
    stage.click("Notizen");
    stage.keys("Ctrl+2");
    stage.rest();
    picture(&stage, "access");
    let outline = stage.outline();
    assert!(outline.contains("Die gewählte Notiz lesen und ändern"));
    assert!(outline.contains("über Speicherdienst"));
    // The tile leads to the store, whose users are on the left then.
    stage.click("Die gewählte Notiz lesen und ändern");
    stage.rest();
    let outline = stage.outline();
    assert!(
        outline.contains("Daten auf dem Laufwerk lesen und schreiben"),
        "{outline}"
    );
    picture(&stage, "access-storage");
}

#[test]
fn without_the_declared_state_the_sentences_remain() {
    let played = Rc::new(Played::default());
    played.undeclared.set(true);
    let app = Monitor::new(Rc::new(Handle(played)), Connections::default());
    let mut stage = Stage::new(app, setup(1000, 650));
    stage.rest();
    stage.click("Notizen");
    stage.keys("Ctrl+2");
    stage.rest();
    picture(&stage, "access-plain");
    let outline = stage.outline();
    assert!(outline.contains("Die gewählte Notiz lesen und ändern"));
    assert!(
        !outline.contains("Wird von niemandem genutzt"),
        "that is not known"
    );
}

#[test]
fn performance_of_the_last_minute() {
    let (mut stage, _) = stage(setup(1000, 650));
    stage.keys("Ctrl+3");
    stage.rest();
    picture(&stage, "performance");
    let outline = stage.outline();
    for text in [
        "Kern 4",
        "1.284",
        "1,3 GB",
        "Durch gemeinsame Inhalte gespart",
    ] {
        assert!(
            outline.replace("\\u{a0}", " ").contains(text),
            "{text}: {outline}"
        );
    }
}

#[test]
fn the_log_is_searched_and_copied() {
    let (mut stage, played) = stage(setup(1000, 650));
    stage.keys("Ctrl+4");
    stage.rest();
    picture(&stage, "log");
    assert!(
        stage.outline().contains("generation 147"),
        "the newest line is visible"
    );
    played
        .log
        .borrow_mut()
        .push("[  200.0000001] shell: info shell: neu".into());
    stage.advance(1100);
    assert!(stage.outline().contains("neu"), "{}", stage.outline());
    stage.keys("Ctrl+F");
    stage.type_text("ready display");
    stage.rest();
    let outline = stage.outline();
    assert!(outline.contains("synordel: ready display") && !outline.contains("ready pci"));
    stage.click("Kopieren");
    assert_eq!(stage.clipboard, "12.500 init: synordel: ready display");
    stage.keys("Ctrl+F");
    stage.keys("Ctrl+A");
    stage.type_text("gibt es nicht");
    stage.rest();
    picture(&stage, "log-nothing");
    stage.click("Alles zeigen");
    stage.click("Warnungen");
    stage.rest();
    stage.click("fault: domain");
    picture(&stage, "log-warnings");
    assert!(stage.outline().contains("display ended with code 1"));
}

#[test]
fn small_large_light_and_english() {
    for (name, language, dark, scale, width, height) in [
        ("light", Language::German, false, 100, 1000, 650),
        ("english-150", Language::English, true, 150, 1000, 650),
        ("light-200", Language::English, false, 200, 900, 600),
        ("narrow", Language::German, true, 100, 760, 480),
        ("large", Language::German, true, 100, 1720, 1000),
    ] {
        let setup = Setup {
            language,
            dark,
            scale,
            ..setup(width, height)
        };
        for (key, part) in [
            ("Ctrl+1", ""),
            ("Ctrl+2", "-access"),
            ("Ctrl+3", "-performance"),
            ("Ctrl+4", "-log"),
        ] {
            let (mut stage, _) = stage(setup);
            stage.keys(key);
            stage.rest();
            picture(&stage, &format!("{name}{part}"));
            assert!(stage.repaint_error().0 <= 2, "{name}{part}");
        }
    }
}

/// Time, which has been at its server, and a probe that has been turned away.
fn traffic(blocked: bool) -> Traffic {
    let target = |host: &str, port, protocol| Target {
        host: host.into(),
        port,
        protocol,
    };
    let server = target("ptbtime1.ptb.de", 123, Protocol::Udp);
    let now = 1_700_000_000_000_000_000;
    let time = Net {
        component: "storage".into(),
        blocked,
        granted: vec![server.clone()],
        reached: vec![Reached {
            target: server.clone(),
            sent: 96,
            received: 96,
            last: now,
        }],
        refused: vec![Refused {
            target: target("werbung.example", 443, Protocol::Tcp),
            reason: Refusal::NotGranted,
            count: 3000,
            last: now,
        }],
        refused_total: 3000,
        sent: 96,
        received: 96,
        last: now,
    };
    let quiet = Net {
        component: "note".into(),
        granted: vec![target("notes.example", 443, Protocol::Tcp)],
        ..Net::default()
    };
    Traffic {
        usage: vec![time, quiet],
        connections: vec![OpenConnection {
            id: 7,
            component: "storage".into(),
            target: server,
            sent: 48,
            received: 48,
            since: now,
        }],
    }
}

fn show_traffic(stage: &mut Stage<Monitor>, played: &Played, blocked: bool) {
    let report = played.report.borrow().clone().expect("somebody watches");
    report(Event::Network(Some(Rc::new(traffic(blocked)))));
    stage.rest();
}

#[test]
fn the_network_shows_who_talks_to_whom_and_can_stop_it() {
    for (width, height, name) in [(1080, 700, "network"), (760, 480, "network-narrow")] {
        let (mut stage, played) = stage(setup(width, height));
        stage.keys("Ctrl+5");
        stage.rest();
        assert!(
            stage
                .outline()
                .contains("Der Netzwerkdienst antwortet nicht.")
        );
        show_traffic(&mut stage, &played, false);
        let outline = stage.outline();
        for text in [
            "Speicherdienst",
            "Notizen",
            "ptbtime1.ptb.de:123 UDP",
            "werbung.example:443 TCP",
            "nicht erlaubt",
            "3.000 abgewiesene Anfragen",
        ] {
            assert!(outline.contains(text), "{text} is missing in\n{outline}");
        }
        picture(&stage, name);
        assert!(stage.layout_error().is_none(), "{:?}", stage.layout_error());
    }
}

#[test]
fn connections_are_ended_and_access_is_taken_away() {
    let (mut stage, played) = stage(setup(1080, 700));
    stage.keys("Ctrl+5");
    show_traffic(&mut stage, &played, false);
    stage.click("Beenden");
    stage.rest();
    stage.click("Netzzugriff entziehen");
    stage.rest();
    assert_eq!(
        *played.asked.borrow(),
        ["end connection 7", "block storage true"]
    );
    // The store could not keep it: said as it is.
    let sentence = "Der Netzzugriff ist entzogen, konnte aber nicht gespeichert werden.";
    assert!(stage.outline().contains(sentence), "{}", stage.outline());
    show_traffic(&mut stage, &played, true);
    assert!(stage.outline().contains("Kein Netzzugriff"));
    picture(&stage, "network-blocked");
    stage.click("Netzzugriff zurückgeben");
    stage.rest();
    assert_eq!(played.asked.borrow()[2], "block storage false");
}

#[test]
fn a_request_from_elsewhere_turns_to_the_network() {
    let (mut stage, played) = stage(setup(1080, 700));
    show_traffic(&mut stage, &played, false);
    let report = played.report.borrow().clone().unwrap();
    report(Event::ShowNetwork);
    stage.rest();
    assert!(stage.outline().contains("Darf erreichen"));
}
