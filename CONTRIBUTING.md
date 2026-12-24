# Contributing to Synordel

Thanks for your interest! Ideas and bug reports are as welcome as code.

## Reporting a bug or an idea

Open an [issue](https://github.com/naturelle137/SYNORDEL/issues). For a bug, say what you did, what happened, what you expected, and attach the serial log (`build/vm/`) if you have it. Please report security problems privately through GitHub's "Report a vulnerability" on the Security tab instead of an issue.

For larger changes, open an issue before you start.

## Setting up

You need a Linux PC with KVM. The easiest way is a [Distrobox](https://distrobox.it) named `synordel-dev`; all scripts enter it on their own:

```sh
distrobox create -n synordel-dev -i registry.fedoraproject.org/fedora-toolbox:44
distrobox enter synordel-dev
sudo dnf install gcc clang lld qemu-system-x86-core qemu-ui-gtk qemu-img edk2-ovmf git
curl -sSf https://sh.rustup.rs | sh -s -- --profile minimal --default-toolchain none
```

Without Distrobox, install the same packages on your system. `rust-toolchain.toml` selects the right compiler on the first build.

| Command | What it does |
|---|---|
| `scripts/vm` | builds your checkout and opens it in a window |
| `scripts/check.sh` | everything CI checks: format, lints, tests, boots in QEMU |
| `scripts/dev cargo xtask shot --help` | starts Synordel without a window, plays input, saves screenshots |

## Making a change

1. Create a branch from `main` and keep the change small and focused.
2. Follow the rules in [AGENTS.md](AGENTS.md); they apply to people and agents alike.
3. Run `scripts/check.sh`.
4. Open a pull request that says what changes and why. Add screenshots if something visible changes.

Code, comments, commits and documentation are in English. Texts in the interface exist in German and English.

## Licence of your contribution

Code is licensed under the [EUPL-1.2](LICENSE), documentation, logos and icons under [CC BY-SA 4.0](LICENSE-CC-BY-SA-4.0). By contributing you agree that your contribution is published under the licence of the part it belongs to, and confirm that you have the right to do so. Name the source and licence of anything you did not write yourself.
