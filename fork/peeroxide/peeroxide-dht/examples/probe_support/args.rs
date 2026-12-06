//! Command-line parsing of `probe`: the sub-command, `--key value` pairs and bare flags.

use std::collections::{HashMap, HashSet};

use super::relay_opts;

/// Options that take no value.
const FLAGS: [&str; 2] = ["firewalled", relay_opts::RELAY_FLAGS[0]];
/// Options that take a value.
const VALUES: [&str; 6] = [
    "bootstrap",
    "server",
    "seed",
    "bytes",
    "private",
    "panic-firewall",
];

/// Parsed command line: the sub-command, `--key value` pairs and bare flags.
pub struct Args {
    pub cmd: String,
    values: HashMap<String, String>,
    flags: HashSet<String>,
}

impl Args {
    pub fn parse(mut argv: impl Iterator<Item = String>) -> Result<Self, String> {
        let cmd = argv.next().ok_or("usage: probe connect|serve [options]")?;
        let mut values = HashMap::new();
        let mut flags = HashSet::new();
        while let Some(arg) = argv.next() {
            let name = arg
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument {arg}"))?
                .to_string();
            if FLAGS.contains(&name.as_str()) {
                flags.insert(name);
                continue;
            }
            if !VALUES.contains(&name.as_str())
                && !relay_opts::RELAY_VALUES.contains(&name.as_str())
            {
                return Err(format!("unknown option --{name}"));
            }
            let value = argv
                .next()
                .ok_or_else(|| format!("--{name} needs a value"))?;
            values.insert(name, value);
        }
        Ok(Self { cmd, values, flags })
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub fn required(&self, name: &str) -> Result<&str, String> {
        self.get(name)
            .ok_or_else(|| format!("--{name} is required"))
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
}

impl relay_opts::RelayArgs for Args {
    fn value(&self, name: &str) -> Option<&str> {
        self.get(name)
    }

    fn has(&self, name: &str) -> bool {
        self.flag(name)
    }
}
