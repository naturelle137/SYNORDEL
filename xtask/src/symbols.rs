//! Names for the kernel addresses in a log.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use synordel_abi::boot::KERNEL_BASE;

use crate::compile;

/// Functions of the kernel, sorted by address.
pub struct Symbols(Vec<(u64, String)>);

impl Symbols {
    /// `kernel` is the program before stripping.
    pub fn read(kernel: &Path) -> Result<Self> {
        let output = Command::new(compile::tool("llvm-nm")?)
            .args(["--demangle", "--numeric-sort", "--defined-only"])
            .arg(kernel)
            .output()
            .context("cannot start llvm-nm")?;
        ensure!(output.status.success(), "llvm-nm failed");
        Ok(Self::parse(&String::from_utf8_lossy(&output.stdout)))
    }

    /// Lines `<address> <type> <name>`; `t` and `T` are code.
    fn parse(text: &str) -> Self {
        let line = |line: &str| {
            let (address, rest) = line.split_once(' ')?;
            let name = rest.strip_prefix("t ").or(rest.strip_prefix("T "))?;
            Some((u64::from_str_radix(address, 16).ok()?, name.to_owned()))
        };
        Symbols(text.lines().filter_map(line).collect())
    }

    /// `address name+offset` for every kernel address in the log, in the
    /// order of the first appearance.
    pub fn explain(&self, log: &str) -> Vec<String> {
        let mut seen = Vec::new();
        for word in log.split(|c: char| !c.is_ascii_alphanumeric()) {
            let digits = word.strip_prefix("0x").unwrap_or(word);
            if let Ok(address) = u64::from_str_radix(digits, 16)
                && address >= KERNEL_BASE
                && !seen.contains(&address)
            {
                seen.push(address);
            }
        }
        seen.into_iter()
            .filter_map(|address| {
                let after = self.0.partition_point(|(start, _)| *start <= address);
                let (start, name) = &self.0[after.checked_sub(1)?];
                Some(format!("{address:#x} {name}+{:#x}", address - start))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_functions() {
        let symbols = Symbols::parse(
            "ffffffff80001000 T start\nffffffff80002000 r TABLE\nffffffff80003000 t core::run",
        );
        let log = "calls: 0xffffffff80001010 ffffffff80003000,\nrip=0xffffffff80001010 0x10";
        assert_eq!(
            symbols.explain(log),
            [
                "0xffffffff80001010 start+0x10",
                "0xffffffff80003000 core::run+0x0"
            ]
        );
    }
}
