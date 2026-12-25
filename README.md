<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logo/logo-horizontal-dark.svg">
    <img src="brand/logo/logo-horizontal-light.svg" alt="Synordel" width="420">
  </picture>
</p>

<p align="center"><em>Engineered for a new era of personal computing.</em></p>

**Deutsch** · [English](#english)

# Synordel

Synordel ist ein Desktop-Betriebssystem, das von Grund auf neu entsteht: mit eigenem Kernel, eigenem Datenspeicher und eigenem Desktop. Es ist keine Linux-Distribution.

> Status: **frühe Entwicklung.** Synordel läuft in einer virtuellen Maschine. Vertraue ihm noch keine Daten an, die du nicht verlieren darfst.

## Was ist anders?

- **Objekte statt Dateien und Ordner.** Du suchst nach Inhalt, verknüpfst, was zusammengehört, und kannst zu früheren Ständen zurück.
- **Rechte durch Handeln.** Ein Programm bekommt genau das, was du ihm gibst. Wählst du ein Objekt aus, darf es dieses eine Objekt sehen und sonst nichts.
- **Sagen, was du willst.** Du beschreibst ein Ziel, siehst den Plan, bevor er läuft, und kannst rückgängig machen, was sich umkehren lässt.
- **Fehler bleiben, wo sie passieren.** Treiber und Dienste laufen getrennt voneinander und starten nach einem Absturz neu.
- **Netz nur, wohin es darf.** Ein Programm erreicht nur die Server, die für es eingetragen sind. Der Systemmonitor zeigt, wer mit wem spricht („wer war im Netz“), beendet Verbindungen und entzieht einem Programm den Zugriff; du kannst das Netzwerk auch ganz ausschalten.
- **KI ist Zusatz, nicht Voraussetzung.** Sie darf vorschlagen, aber sich selbst keine Rechte geben. Das System funktioniert vollständig ohne sie.

![Ein Kontext mit verknüpften Objekten](docs/screenshots/context.png)
![Ein Ziel in eigenen Worten wird zum Plan](docs/screenshots/goal.png)

## Was wird gesendet?

Mit eingeschaltetem Netzwerk: die Anfrage nach einer Adresse an das eigene Netz (DHCP), die Anfrage nach dem Namen `ptbtime1.ptb.de` an dessen Nameserver und die Frage nach der Uhrzeit an diesen Zeitserver der Physikalisch-Technischen Bundesanstalt, beim Start und dann stündlich. Sonst nichts. Ausgeschaltet (Konfiguration › Netzwerk) verlässt kein Datenpaket den Rechner.

## Ausprobieren

Lade die neueste Version von der [Release-Seite](https://github.com/naturelle137/SYNORDEL/releases), entpacke sie und starte `./start.sh`. Du brauchst einen Linux-PC mit KVM, QEMU und OVMF. Der Prozessor sollte AVX2 und SMAP beherrschen (Intel ab Broadwell, AMD ab Ryzen).

Wie du Synordel selbst baust, steht in [CONTRIBUTING.md](CONTRIBUTING.md).

## Mitmachen

Synordel ist ein privates Hobbyprojekt, das weitgehend von KI-Agenten unter Leitung eines Projektverantwortlichen entwickelt wird. Ideen, Fehlermeldungen und Beiträge sind willkommen: siehe [CONTRIBUTING.md](CONTRIBUTING.md). Die technische Dokumentation in [docs](docs) ist englisch und vor allem für die Agenten geschrieben. Ein Handbuch für Menschen folgt später.

## Lizenzen

- Code: [EUPL-1.2](LICENSE)
- Dokumentation, Logos und Icons: [CC BY-SA 4.0](LICENSE-CC-BY-SA-4.0)
- Schriften: SIL Open Font License, siehe [brand/fonts](brand/fonts)

---

# English

Synordel is a desktop operating system written from scratch, with its own kernel, its own data store and its own desktop. It is not a Linux distribution.

> Status: **early development.** Synordel runs in a virtual machine. Do not trust it with data you cannot afford to lose yet.

## What is different?

- **Objects instead of files and folders.** You search by content, link what belongs together and can go back to earlier states.
- **Permission by action.** A program gets exactly what you hand it. Choose an object, and it may see that one object and nothing else.
- **Say what you want.** You describe a goal, see the plan before it runs, and can undo whatever is reversible.
- **Failures stay where they happen.** Drivers and services run isolated from each other and restart after a crash.
- **Network only where allowed.** A program reaches only the servers named for it. The system monitor shows who talks to whom ("who used the network"), ends connections and takes a program's access away; you can also switch the network off altogether.
- **AI is an addition, not a requirement.** It may suggest, but never grant itself permissions. The system works completely without it.

![A goal in your own words becomes a plan](docs/screenshots/goal.png)

## What is sent?

With the network switched on: the request for an address to your own network (DHCP), the lookup of the name `ptbtime1.ptb.de` at that network's name server, and the question for the time to this time server of Germany's national metrology institute (PTB), at the start and then hourly. Nothing else. Switched off (Configuration › Network), no packet leaves the machine.

## Try it

Download the latest version from the [releases page](https://github.com/naturelle137/SYNORDEL/releases), unpack it and run `./start.sh`. You need a Linux PC with KVM, QEMU and OVMF. The processor should support AVX2 and SMAP (Intel Broadwell or AMD Ryzen and later).

[CONTRIBUTING.md](CONTRIBUTING.md) explains how to build Synordel yourself.

## Contribute

Synordel is a private hobby project, developed largely by AI agents under a human project owner. Ideas, bug reports and contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md). The technical documentation in [docs](docs) is written mainly for the agents. A handbook for people will follow later.

## Licences

- Code: [EUPL-1.2](LICENSE)
- Documentation, logos and icons: [CC BY-SA 4.0](LICENSE-CC-BY-SA-4.0)
- Fonts: SIL Open Font License, see [brand/fonts](brand/fonts)
