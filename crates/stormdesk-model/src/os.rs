//! THEME-010: what the operating system calls itself, from its os-release file, by freedesktop.org's
//! os-release specification. stormdesk is the desktop; what people log in to has a name of its own.

/// The places of the file, the first there is being the one that counts.
pub const FILES: [&str; 2] = ["/etc/os-release", "/usr/lib/os-release"];

/// What it is called where the file says nothing.
pub const FALLBACK: &str = "stormdesk";

/// What the file says. A field that is missing or empty is `None`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OsRelease {
    name: Option<String>,
    pretty_name: Option<String>,
    logo: Option<String>,
}

impl OsRelease {
    pub fn parse(text: &str) -> Self {
        let mut os = Self::default();
        for line in text.lines().map(str::trim) {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let field = match key {
                "NAME" => &mut os.name,
                "PRETTY_NAME" => &mut os.pretty_name,
                "LOGO" => &mut os.logo,
                _ => continue,
            };
            // As in a shell, the last one counts.
            *field = Some(unquoted(value)).filter(|v| !v.is_empty());
        }
        os
    }

    /// Whether it has a name of its own.
    pub fn is_named(&self) -> bool {
        self.name.is_some() || self.pretty_name.is_some()
    }

    /// Its name without the version, where the file has that.
    pub fn name(&self) -> &str {
        let name = self.name.as_deref().or(self.pretty_name.as_deref());
        name.unwrap_or(FALLBACK)
    }

    /// Its name as it is shown in full, mostly with the version.
    pub fn full_name(&self) -> &str {
        self.pretty_name.as_deref().unwrap_or(self.name())
    }

    /// The name of its logo's icon, or the logo's path.
    pub fn logo(&self) -> Option<&str> {
        self.logo.as_deref()
    }
}

/// A value as a shell reads it, on one line and without control characters.
fn unquoted(value: &str) -> String {
    let mut out = String::new();
    let mut quote = None;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if q == c => quote = None,
            // In double quotes a backslash is one, except before what it is there for.
            (Some('"'), '\\') => match chars.next() {
                Some(n @ ('"' | '\\' | '$' | '`')) => out.push(n),
                Some(n) => out.extend(['\\', n]),
                None => {}
            },
            (None, '\\') => out.extend(chars.next()),
            // What follows is not the value's.
            (None, _) if c.is_whitespace() => break,
            _ => out.push(c),
        }
    }
    out.retain(|c| !c.is_control());
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// THEME-010-a.
    #[test]
    fn theme_010_a_the_names() {
        let all = OsRelease::parse(
            "# about\nNAME=\"Some OS\"\nID=some\nPRETTY_NAME=\"Some OS 1.2\"\nLOGO=some-logo\n",
        );
        assert_eq!((all.name(), all.full_name()), ("Some OS", "Some OS 1.2"));
        assert_eq!(all.logo(), Some("some-logo"));
        assert!(all.is_named());

        let pretty = OsRelease::parse("PRETTY_NAME='Some OS 1.2'");
        assert_eq!(pretty.name(), "Some OS 1.2");
        let name = OsRelease::parse("NAME=Some\nPRETTY_NAME=\"\"");
        assert_eq!((name.name(), name.full_name()), ("Some", "Some"));

        for nothing in ["", "NAME=\nPRETTY_NAME=''", "#NAME=x\nnonsense"] {
            let os = OsRelease::parse(nothing);
            assert_eq!((os.name(), os.full_name()), (FALLBACK, FALLBACK));
            assert!(!os.is_named() && os.logo().is_none());
        }
    }

    #[test]
    fn values_as_a_shell_reads_them() {
        for (value, want) in [
            ("plain", "plain"),
            ("plain # said about it", "plain"),
            (r#""a \"b\" \$c \n""#, r#"a "b" $c \n"#),
            (r"'a \b'", r"a \b"),
            (r"a\ b", "a b"),
            ("\"a\u{1b}[31m\"", "a[31m"),
            ("\"not closed", "not closed"),
        ] {
            assert_eq!(unquoted(value), want, "{value}");
        }
    }
}
