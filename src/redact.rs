//! Secret redaction for anything that leaves the session folder (ADR 006).
//!
//! A [`Redactor`] takes text and gives it back with every secret it
//! recognises replaced by `[REDACTED:<rule id>]`, plus a count of what it
//! replaced per rule. The report uses it today; the LLM pass (M5) is meant
//! to call the same API on everything it sends.
//!
//! Rules are regular expressions, applied one after the other, most specific
//! first, so a GitHub token inside `GITHUB_TOKEN=...` is reported as a
//! `github-token` and not as a generic assignment. Text already replaced is
//! never matched again. Generic high-entropy strings are only redacted next
//! to a word like `key` or `token`, so git SHAs, UUIDs and checksums in
//! ordinary output survive: a report full of `[REDACTED]` is useless for
//! debugging.
//!
//! Redact *cleaned* text (escape codes removed): colour codes in the middle
//! of a token would otherwise hide it from the rules. Redact whole texts
//! before trimming them: a private key block spans many lines.
//!
//! # Using it
//!
//! ```ignore
//! let redactor = Redactor::new(Scope::Secrets); // or Redactor::default()
//! let mut total = Findings::default();
//! let safe = redactor.redact_into(&text, &mut total); // String, secrets replaced
//! // ... once per piece of text, then:
//! eprintln!("bbx: redacted {total}"); // "3 secrets (2 github-token, 1 url-password)"
//! ```
//!
//! [`Redactor::redact`] gives the text and that text's [`Findings`] instead.
//! Redacting is idempotent (placeholders are never matched again), so text
//! already redacted can safely go through again. It never fails and never
//! panics; it is pure, so any thread may call it.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use regex::{Captures, Regex};

/// What a [`Redactor`] looks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Scope {
    /// Tokens, keys and passwords. Emails, IP addresses and host names are
    /// kept, since a debugging report usually needs them.
    #[default]
    Secrets,
    /// Secrets, plus email addresses and IPv4 addresses.
    SecretsAndPii,
}

/// Replaces secrets in text. Cheap to create and to copy; the rules are
/// compiled once per process.
#[derive(Debug, Clone, Copy, Default)]
pub struct Redactor {
    scope: Scope,
}

/// Text after redaction, with what was replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redacted {
    pub text: String,
    pub findings: Findings,
}

/// How many replacements each rule made. Rule ids are stable: they appear
/// in reports and in the `[REDACTED:<id>]` placeholders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Findings {
    by_rule: BTreeMap<&'static str, usize>,
}

impl Redactor {
    pub fn new(scope: Scope) -> Self {
        Self { scope }
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Returns `text` with every secret the rules recognise replaced. The
    /// result never contains a matched secret, even in part: a replacement
    /// covers the whole value.
    pub fn redact(&self, text: &str) -> Redacted {
        let mut findings = Findings::default();
        let mut current = text.to_string();
        for rule in RULES.iter() {
            if rule.pii && self.scope != Scope::SecretsAndPii {
                continue;
            }
            if let Some(changed) = rule.apply(&current, &mut findings) {
                current = changed;
            }
        }
        Redacted {
            text: current,
            findings,
        }
    }

    /// [`Redactor::redact`] for callers that redact many texts and report
    /// one total (the report, the LLM prompt): adds this text's findings to
    /// `total` and returns the redacted text.
    pub fn redact_into(&self, text: &str, total: &mut Findings) -> String {
        let out = self.redact(text);
        total.merge(&out.findings);
        out.text
    }
}

impl Findings {
    /// Total number of replacements.
    pub fn total(&self) -> usize {
        self.by_rule.values().sum()
    }

    pub fn is_empty(&self) -> bool {
        self.by_rule.is_empty()
    }

    /// Replacements per rule id, most frequent first (then by id), so
    /// summaries are stable.
    pub fn by_rule(&self) -> Vec<(&'static str, usize)> {
        let mut rows: Vec<_> = self.by_rule.iter().map(|(id, n)| (*id, *n)).collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        rows
    }

    /// Adds another text's findings, for a total over many texts.
    pub fn merge(&mut self, other: &Findings) {
        for (id, n) in &other.by_rule {
            *self.by_rule.entry(id).or_default() += n;
        }
    }

    /// True if a PII rule (email, IP address) made a replacement, so a
    /// summary doesn't call an email address a "secret".
    fn has_pii(&self) -> bool {
        RULES
            .iter()
            .any(|r| r.pii && self.by_rule.contains_key(r.id))
    }
}

/// `3 secrets (2 github-token, 1 url-password)`, or `no secrets`.
impl fmt::Display for Findings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = self.total();
        let noun = match (self.has_pii(), total) {
            (true, 1) => "item",
            (true, _) => "items",
            (false, 1) => "secret",
            (false, _) => "secrets",
        };
        if total == 0 {
            return write!(f, "no {noun}");
        }
        let parts: Vec<String> = self
            .by_rule()
            .iter()
            .map(|(id, n)| format!("{n} {id}"))
            .collect();
        write!(f, "{total} {noun} ({})", parts.join(", "))
    }
}

/// The text that replaces a secret found by rule `id`.
pub fn placeholder(id: &str) -> String {
    format!("[REDACTED:{id}]")
}

const PLACEHOLDER_START: &str = "[REDACTED:";

// ---- rules ---------------------------------------------------------------

/// A rule before compiling. The part replaced is the named group `s` (or
/// `s2`, `s3`, whichever took part in the match), else the whole match:
/// `https://user:[REDACTED:url-password]@host` keeps the user and host.
struct Spec {
    id: &'static str,
    /// Off unless the scope includes PII.
    pii: bool,
    pattern: String,
    /// Second look at the part to replace, for what a regex can't say
    /// (entropy, "not a `$VARIABLE`").
    check: fn(&str) -> bool,
    /// Look at the whole match, for when the words around the value decide
    /// (`public key: …` is kept). True keeps the match as it is.
    keep: fn(&Captures<'_>) -> bool,
}

struct Rule {
    id: &'static str,
    pii: bool,
    regex: Regex,
    check: fn(&str) -> bool,
    keep: fn(&Captures<'_>) -> bool,
}

/// Groups that hold the secret, by preference. Alternatives of one pattern
/// (quoted or not) need different names.
const SECRET_GROUPS: &[&str] = &["s", "s2", "s3"];

impl Rule {
    /// The text with this rule's matches replaced, or `None` if nothing
    /// matched (the common case, so no copy is made).
    fn apply(&self, text: &str, findings: &mut Findings) -> Option<String> {
        let mut out = String::new();
        let mut last = 0;
        for caps in self.regex.captures_iter(text) {
            let Some(m) = SECRET_GROUPS
                .iter()
                .find_map(|g| caps.name(g))
                .or_else(|| caps.get(0))
            else {
                continue;
            };
            let secret = m.as_str();
            if secret.is_empty()
                || secret.starts_with(PLACEHOLDER_START)
                || !(self.check)(secret)
                || (self.keep)(&caps)
            {
                continue;
            }
            out.push_str(&text[last..m.start()]);
            out.push_str(&placeholder(self.id));
            last = m.end();
            *findings.by_rule.entry(self.id).or_default() += 1;
        }
        if last == 0 {
            return None;
        }
        out.push_str(&text[last..]);
        Some(out)
    }
}

/// End of a key name that holds a password: `password`, `DB_PASSWORD`,
/// `dbPassword`, `passwd`, `passphrase`, `DB_PASS` (but not `bypass`), then
/// an optional closing quote (JSON). A bare `pass` is [`BARE_PASS`].
const PASSWORD_KEY: &str =
    r#"(?:\b[A-Za-z0-9_.-]*(?:password|passwd|passphrase)|\b[A-Za-z0-9.-]*[_.-]pass)\b["']?"#;
/// `pass` alone. Test runners print `PASS: name` and `pass=3`, so it only
/// counts with `=` and a value that isn't a small number, or with a quoted
/// value (`"pass": "x"`).
const BARE_PASS: &str = r#"\bpass\b["']?"#;
/// End of a key name that holds a token or key: `token`, `GITHUB_TOKEN`,
/// `client_secret`, `api_key`, `apiKey`, `x-api-key`, `SECRET_KEY`,
/// WireGuard's `PresharedKey`, kubeconfig's `client-key-data`. It must
/// *end* the name, so `tokenizer`, `max_tokens` and `secretName` don't count.
const SECRET_KEY: &str = r#"\b[A-Za-z0-9_.-]*(?:secret|token|(?:api|access|secret|private|preshared|signing|encryption|master|auth|account|client|app|license|service)[_.-]?key|apikey|client-key-data)\b["']?"#;
/// A looser secret-ish word for the entropy rule: `key`, `FOO_KEY`,
/// `apiKey`, `session id`, `sig`. A prefix must end in `_ . -` or be
/// camelCase, so `monkey`, `hotkey` and `keyboard` don't count.
const ENTROPY_KEY: &str = concat!(
    r#"\b(?:(?:[A-Za-z0-9]*[_.-])*(?i:key|token|secret|password|passwd|passphrase|pass|auth|credentials?|cred|cookie|session(?:[ _-]?id)?|sid|signature|sig|salt|pat)"#,
    r#"|[a-z][A-Za-z0-9]*(?:Key|Token|Secret|Password|Passwd|Pass|Auth|Credentials?|Cookie|Session(?:Id|ID)?|Signature|Sig|Salt))\b["']?"#
);

/// `=`, `:=` or `=>`, then a value: quoted (the inside is replaced) or a
/// bare word up to a space, quote, `,`, `;`, `&` or `|`.
const ASSIGN_VALUE: &str = r#"[ \t]*(?:=>|:=|=)[ \t]*(?:"(?P<s>[^"\n]*)"|'(?P<s2>[^'\n]*)'|(?P<s3>[^\s"'`,;&|=][^\s"'`,;&|]*))"#;
/// `:` then a value. Unquoted values only count at the end of the line
/// (comments allowed), because `passwd: all authentication tokens updated`
/// is a message, while `Password: hunter2` and YAML's `password: x` aren't.
const COLON_VALUE: &str = r#"[ \t]*:[ \t]*(?:"(?P<s>[^"\n]*)"|'(?P<s2>[^'\n]*)'|(?P<s3>[^\s"'`,;&|]+)[ \t]*(?:#[^\n]*)?$)"#;
/// `:` then a quoted value only.
const QUOTED_COLON_VALUE: &str = r#"[ \t]*:[ \t]*(?:"(?P<s>[^"\n]*)"|'(?P<s2>[^'\n]*)')"#;

/// The value of a command-line option: quoted (the inside is replaced, so
/// `-p"a b"` goes whole) or a bare word.
const FLAG_VALUE: &str = r#"(?:"(?P<s>[^"\n]*)"|'(?P<s2>[^'\n]*)'|(?P<s3>[^\s;&|]+))"#;

/// How private keys start in base64, for a key body without its BEGIN
/// line: OpenSSH (`openssh-key-v1`), PKCS#1 RSA, PKCS#8 RSA, PKCS#8 EC,
/// PKCS#8 Ed25519/X25519, SEC1 EC (P-256, P-384, P-521). Certificates and
/// public keys start differently (`MIIDdzCCA…`, `MIIBIjAN…`).
const PRIVATE_KEY_STARTS: &str = concat!(
    r"b3BlbnNzaC1rZXktdjE",
    r"|MII[A-Za-z0-9+/]{3}IBA(?:AK|DAN)",
    r"|MIG[A-Za-z0-9+/]AgEAMBMG",
    r"|MC4CAQAwBQYDK2V[wu]",
    r"|MHcCAQEE|MIGkAgEBBD|MIHcAgEBBE",
);

const BEGIN_KEY: &str = r"-----BEGIN[ A-Z0-9]*PRIVATE KEY(?: BLOCK)?-----";
const END_KEY: &str = r"-----END[ A-Z0-9]*PRIVATE KEY(?: BLOCK)?-----";

/// Shorthand for the table below.
fn spec(id: &'static str, pattern: impl Into<String>, check: fn(&str) -> bool) -> Spec {
    Spec {
        id,
        pii: false,
        pattern: pattern.into(),
        check,
        keep: never,
    }
}

/// Every rule, in the order applied: specific formats first, then
/// command-line flags and assignments, then the generic entropy rule, then
/// PII.
fn specs() -> Vec<Spec> {
    vec![
        // A whole key block. Without an END (output cut short, `head id_rsa`)
        // everything to the end of the text goes: the rest is key material.
        spec(
            "private-key",
            format!(r"(?s){BEGIN_KEY}.*?(?:{END_KEY}|\z)"),
            always,
        ),
        // The end of a block whose start isn't in this text (`tail id_rsa`):
        // the key lines just above its END.
        spec(
            "private-key",
            format!(r"(?m)(?:^[ \t+]*[A-Za-z0-9+/=]{{16,}}[ \t]*\r?\n)+[ \t+]*{END_KEY}"),
            always,
        ),
        // A key body without its BEGIN line (`cat` of a key with the
        // first line cut, a key pasted on its own): DER and OpenSSH private
        // keys start with a few fixed bytes, so their base64 does too. The
        // following base64 lines go with it.
        spec(
            "private-key",
            format!(
                r"(?m)^[ \t+]*(?:{PRIVATE_KEY_STARTS})[A-Za-z0-9+/=]*(?:[ \t]*\r?\n[ \t+]*[A-Za-z0-9+/=]{{16,}})*"
            ),
            always,
        ),
        // A text that is nothing but one 32-byte key in base64: `cat wg.key`,
        // `wg genkey`. (`wg pubkey` prints the same shape; redacting a public
        // key costs a placeholder, keeping a private one would leak it.)
        spec(
            "private-key",
            r"\A[ \t\r\n]*(?P<s>[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]=)[ \t\r\n]*\z",
            letters_and_digits,
        ),
        spec(
            "aws-access-key",
            r"\b(?:A3T[A-Z0-9]|AKIA|ASIA|ABIA|ACCA|AGPA|AIDA|AIPA|ANPA|ANVA|AROA|APKA)[A-Z0-9]{16}\b",
            always,
        ),
        // Secret keys are 40 base64 characters with nothing to recognise
        // them by, so only next to their name, or echoed by `aws configure`.
        spec(
            "aws-secret-key",
            r#"(?i)(?:aws_?secret_?(?:access_?)?key|secret_?access_?key)["']?[ \t]*(?:=>|[:=])[ \t]*["']?(?P<s>[A-Za-z0-9/+=]{40,})"#,
            always,
        ),
        spec(
            "aws-secret-key",
            r"(?i)aws secret access key \[[^\]\n]*\]:[ \t]*(?P<s>\S+)",
            always,
        ),
        // No `\b` around these prefixes: they are distinctive enough, and a
        // token can be glued to a word (`\e[31mghp_…` typed in a command,
        // `ghp_…_old`).
        spec(
            "github-token",
            r"(?:gh[pousr]_[A-Za-z0-9]{36,255}|github_pat_[A-Za-z0-9_]{22,255})",
            always,
        ),
        spec(
            "gitlab-token",
            r"gl(?:pat|ptt|dt|rt)-[A-Za-z0-9_-]{20,}",
            always,
        ),
        spec("slack-token", r"xox[abposre]-[A-Za-z0-9-]{10,}", always),
        spec(
            "slack-webhook",
            r"https://hooks\.slack\.com/(?:services|workflows)/(?P<s>[A-Za-z0-9/_-]{20,})",
            always,
        ),
        spec(
            "stripe-key",
            r"\b(?:(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}|whsec_[A-Za-z0-9]{24,})",
            always,
        ),
        spec("google-api-key", r"\bAIza[0-9A-Za-z_-]{35}", always),
        // Before `openai-key`, which would also match `sk-ant-…`.
        spec("anthropic-key", r"\bsk-ant-[A-Za-z0-9_-]{20,}", always),
        spec(
            "openai-key",
            r"\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_-]{20,}",
            letters_and_digits,
        ),
        spec(
            "jwt",
            r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]*",
            always,
        ),
        spec("npm-token", r"\bnpm_[A-Za-z0-9]{36}\b", always),
        // HashiCorp Vault service, batch and recovery tokens.
        spec("vault-token", r"\bhv[sbr]\.[A-Za-z0-9_-]{24,}", always),
        spec(
            "huggingface-token",
            r"\bhf_[A-Za-z0-9]{34}\b",
            mixed_case_or_digits,
        ),
        // `scheme://user:pass@host` keeps the user and host. The password
        // runs to the last `@` before the path, so `p@ss` goes whole.
        spec(
            "url-password",
            r"\b[A-Za-z][A-Za-z0-9+.-]*://[^\s:/?#@\[\]]+:(?P<s>[^\s/?#]+)@",
            is_value,
        ),
        spec(
            "auth-header",
            r#"(?i)\b(?:proxy-)?authorization["']?[ \t]*[:=][ \t]*["']?(?:(?:bearer|basic|token|digest|negotiate|apikey)[ \t]+)?(?P<s>[^\s"']+)"#,
            not_auth_scheme,
        ),
        // `Bearer <token>` without its header (logs, cut `curl -v` lines).
        spec(
            "auth-header",
            r"(?i)\bbearer[ \t]+(?P<s>[A-Za-z0-9._~+/-]{16,}=*)",
            is_value,
        ),
        // `mysql -pSECRET`: only attached, since `mysql -p db` prompts and
        // `db` is the database. Other programs use `-p` for ports and paths.
        spec(
            "cli-password",
            format!(
                r"\b(?:mysql|mariadb|mysqldump|mysqladmin|mysqlcheck|mysqlimport|mysqlshow|mysqlpump|mysqlsh|mariadb-dump|mariadb-admin)\b[^\n;&|]*?[ \t]-p{FLAG_VALUE}"
            ),
            is_value,
        ),
        spec(
            "cli-password",
            format!(r"\bsshpass\b[^\n;&|]*?[ \t]-p[ \t]*{FLAG_VALUE}"),
            is_value,
        ),
        spec(
            "cli-password",
            format!(
                r"\b(?:docker|podman|buildah|skopeo|helm(?:[ \t]+registry)?)[ \t]+login\b[^\n;&|]*?[ \t]-p[ \t]*{FLAG_VALUE}"
            ),
            is_value,
        ),
        spec(
            "cli-password",
            format!(r"\bredis-cli\b[^\n;&|]*?[ \t]-a[ \t]+{FLAG_VALUE}"),
            is_value,
        ),
        spec(
            "cli-password",
            r#"\bcurl\b[^\n;&|]*?[ \t](?:-u|--user)(?:[ \t]+|=)?(?:"[^"\n:]*:(?P<s>[^"\n]*)"|'[^'\n:]*:(?P<s2>[^'\n]*)'|[^\s:;&|"']+:(?P<s3>[^\s;&|]+))"#,
            is_value,
        ),
        // `--password x`, `--db-password=x`, `--token x`, `-passin pass:x`.
        // A following option (`--password --user x`) isn't a value.
        spec(
            "cli-password",
            format!(
                r"(?i)(?:^|[ \t])--?(?:[a-z0-9]+-)*(?:password|passwd|passphrase|pass|passin|passout|token|secret|api-?key|access-?key|secret-?key)(?:[ \t]+|=){FLAG_VALUE}"
            ),
            flag_value,
        ),
        // ~/.netrc: `machine <host>` (or `default`), then `login`/`account`
        // pairs, then `password <value>`, on one line or several. Only at
        // the start of a line, and the value must end the line or come
        // before another netrc word, so prose like "machine learning
        // password reset flow" is kept.
        spec(
            "netrc-password",
            r"(?m)^[ \t]*(?:machine[ \t]+\S+|default)(?:[ \t]*\r?\n)?(?:[ \t]+(?:login|account)[ \t]+\S+(?:[ \t]*\r?\n)?)*[ \t]+password[ \t]+(?P<s>\S+)(?:[ \t]*\r?$|[ \t]+(?:login|account|machine|default|macdef)\b)",
            is_value,
        ),
        // ~/.pgpass: `host:port:database:user:password`, one per line. The
        // port is digits or `*`, the database and user start with a letter
        // (or are `*`), and the password ends the line (its own `:` are
        // escaped as `\:`), so MAC addresses, times and `grep -n` output
        // don't look like one.
        spec(
            "pgpass-password",
            r"(?m)^[ \t]*[^:\s#]+:(?:[0-9]{1,5}|\*):(?:\*|[A-Za-z_][^:\s]*):(?:\*|[A-Za-z_][^:\s]*):(?P<s>(?:[^:\s\\]|\\.)+)[ \t]*\r?$",
            is_value,
        ),
        spec(
            "password-assignment",
            format!("(?i){PASSWORD_KEY}{ASSIGN_VALUE}"),
            is_value,
        ),
        spec(
            "password-assignment",
            format!("(?im){PASSWORD_KEY}{COLON_VALUE}"),
            is_value,
        ),
        spec(
            "password-assignment",
            format!("(?i){BARE_PASS}{ASSIGN_VALUE}"),
            secret_value,
        ),
        spec(
            "password-assignment",
            format!("(?i){BARE_PASS}{QUOTED_COLON_VALUE}"),
            is_value,
        ),
        spec(
            "secret-assignment",
            format!("(?i){SECRET_KEY}{ASSIGN_VALUE}"),
            secret_value,
        ),
        spec(
            "secret-assignment",
            format!("(?im){SECRET_KEY}{COLON_VALUE}"),
            secret_value,
        ),
        // `<password>x</password>` in XML configs (Maven's settings.xml).
        spec(
            "secret-assignment",
            r"(?i)<(?:[A-Za-z0-9_:-]*(?:password|passwd|secret|token|api_?key))>(?P<s>[^<\n]+)</",
            is_value,
        ),
        // A random-looking word right after a secret-ish word: `API key:
        // Zx8Qp2…`, `FOO_KEY=…`, `session id 3fa9…`. The entropy check and
        // the keyword together keep SHAs and UUIDs in plain output.
        // The word before the keyword is matched too, so `public key: …`
        // and `kernel signing key: <hex>` can be kept (see
        // [`public_or_an_id`]).
        Spec {
            keep: public_or_an_id,
            ..spec(
                "high-entropy",
                format!(
                    r#"(?:\b(?P<pre>(?i:public|pub|signing))[ \t]+)?(?P<k>{ENTROPY_KEY})(?:[ \t]*(?:=>|:=|[:=])[ \t]*|[ \t]+(?:(?:is|was)[ \t]*:?[ \t]*)?)["']?(?P<s>[A-Za-z0-9+/_=~-]{{20,}})"#
                ),
                high_entropy,
            )
        },
        Spec {
            pii: true,
            ..spec(
                "email",
                r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}\b",
                always,
            )
        },
        Spec {
            pii: true,
            ..spec(
                "ipv4",
                r"\b(?:(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])\b",
                not_local_ip,
            )
        },
    ]
}

/// Compiles a rule pattern with ASCII word boundaries. A Unicode `\b`
/// stops the regex crate's fast engine on any non-ASCII text (one `…` or
/// `é` is enough), and the slow fallback took ~1 min per 8 MiB of output.
/// Secrets and key names are ASCII, so nothing is lost.
fn compile(pattern: &str) -> Result<Regex, regex::Error> {
    Regex::new(&pattern.replace(r"\b", r"(?-u:\b)"))
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    specs()
        .into_iter()
        .map(|spec| Rule {
            id: spec.id,
            pii: spec.pii,
            // The patterns are fixed, and the `every_pattern_compiles` test
            // builds each one, so this can't fail at run time.
            regex: compile(&spec.pattern).expect("built-in redaction pattern compiles"),
            check: spec.check,
            keep: spec.keep,
        })
        .collect()
});

// ---- checks --------------------------------------------------------------

fn always(_: &str) -> bool {
    true
}

fn never(_: &Captures<'_>) -> bool {
    false
}

/// For the entropy rule: a public key (`public key: …`, `publicKey=…`,
/// `pub_key …`), a certificate's id (`kernel signing key: <hex>` in dmesg)
/// or a UUID after `session id` names something, it isn't a secret.
fn public_or_an_id(caps: &Captures<'_>) -> bool {
    let value = caps.name("s").map_or("", |m| m.as_str());
    let pre = caps
        .name("pre")
        .map_or(String::new(), |m| m.as_str().to_ascii_lowercase());
    let key: String = caps
        .name("k")
        .map_or("", |m| m.as_str())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let public = pre.starts_with("pub") || key.starts_with("publickey") || key == "pubkey";
    let certificate_id = pre == "signing" && value.chars().all(|c| c.is_ascii_hexdigit());
    let session_uuid =
        (key.ends_with("session") || key.ends_with("sessionid") || key == "sid") && is_uuid(value);
    public || certificate_id || session_uuid
}

/// `550e8400-e29b-41d4-a716-446655440000`: 8-4-4-4-12 hex digits.
fn is_uuid(v: &str) -> bool {
    let parts: Vec<&str> = v.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(p, n)| p.len() == n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// A call in source code: `getpass.getpass()`, `input(` and
/// `getpass(prompt=` (a quoted argument ends the bare word),
/// `rpassword::read_password()?`. The value is computed when the code
/// runs; the text has no secret in it. Something in the parentheses that
/// isn't cut by a quote (`Pa55(word)`) doesn't count.
fn is_call(v: &str) -> bool {
    let Some((name, args)) = v.split_once('(') else {
        return false;
    };
    let ends_like_a_call = args.is_empty() || args.starts_with(')') || args.ends_with('=');
    name.len() >= 2
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':'))
        && ends_like_a_call
}

/// False for things that stand for a value rather than being one: a
/// `$VARIABLE`, `$(command)`, a template, a mask, a placeholder or a
/// keyword. `password=$DB_PASS` shows how the secret got there, which is
/// useful in a report and not a leak.
fn is_value(v: &str) -> bool {
    let v = v.trim();
    if v.is_empty() {
        return false;
    }
    let env_ref = v
        .strip_prefix("${")
        .and_then(|r| r.strip_suffix('}'))
        .or_else(|| v.strip_prefix('$'))
        .is_some_and(|name| {
            !name.is_empty()
                && name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        });
    let template = v.starts_with("$(") || v.starts_with("{{") || v.starts_with("${{") || is_call(v);
    let mask = v.chars().all(|c| matches!(c, '*' | '•' | '●'));
    let placeholder = v.starts_with('<') && v.ends_with('>');
    // `(using password: YES)` is MySQL saying whether one was given.
    let word = v.strip_suffix(')').unwrap_or(v);
    let keyword = [
        "null",
        "none",
        "nil",
        "true",
        "false",
        "undefined",
        "yes",
        "no",
    ]
    .iter()
    .any(|k| word.eq_ignore_ascii_case(k));
    !(env_ref || template || mask || placeholder || keyword)
}

/// [`is_value`], not a short number and not only punctuation: `token: 3`
/// and `secret=0` are counts and flags, `Unexpected token: ')'` is a parser
/// error, not credentials.
fn secret_value(v: &str) -> bool {
    is_value(v)
        && !(v.len() < 8 && v.chars().all(|c| c.is_ascii_digit()))
        && v.chars().any(char::is_alphanumeric)
}

/// The value after `--password`: not another option.
fn flag_value(v: &str) -> bool {
    is_value(v) && !v.starts_with('-')
}

/// `Authorization: Bearer` with nothing after it has no credential.
fn not_auth_scheme(v: &str) -> bool {
    let schemes = ["bearer", "basic", "token", "digest", "negotiate", "apikey"];
    is_value(v) && !schemes.iter().any(|s| v.eq_ignore_ascii_case(s))
}

/// Hugging Face tokens are letters, upper and lower case mixed: a name in
/// one case (`hf_` plus a lowercase word) isn't one.
fn mixed_case_or_digits(v: &str) -> bool {
    let upper = v.chars().any(|c| c.is_ascii_uppercase());
    let lower = v.chars().any(|c| c.is_ascii_lowercase());
    let digit = v.chars().any(|c| c.is_ascii_digit());
    (upper && lower) || (digit && (upper || lower))
}

fn letters_and_digits(v: &str) -> bool {
    v.chars().any(|c| c.is_ascii_digit()) && v.chars().any(|c| c.is_ascii_alphabetic())
}

/// Bits of Shannon entropy per character. A random 20-character base62
/// string scores about 4; words and paths score lower.
fn entropy(v: &str) -> f64 {
    let mut counts: BTreeMap<char, usize> = BTreeMap::new();
    for c in v.chars() {
        *counts.entry(c).or_default() += 1;
    }
    let len = v.chars().count() as f64;
    counts
        .values()
        .map(|&n| {
            let p = n as f64 / len;
            -p * p.log2()
        })
        .sum()
}

/// Minimum [`entropy`] for the generic rule. Measured: random hex and
/// base64 tokens of 20+ characters score 3.8–4.3, a run like `aaaa…1`
/// under 1. Identifiers made of words score 3.5–3.9 too
/// (`node20-linux-x64-cache`), so [`made_of_words`] sorts those out.
const MIN_ENTROPY: f64 = 3.5;

/// Looks random: letters and digits mixed, high entropy, not a path, not
/// a name made of words.
fn high_entropy(v: &str) -> bool {
    is_value(v)
        && !v.starts_with(['/', '~'])
        && letters_and_digits(v)
        && entropy(v) >= MIN_ENTROPY
        && !made_of_words(v)
}

/// Two or more parts of 4+ letters between `-`, `_` or `.`:
/// `build_2026_release_candidate`, `version-2026-10-21-release`. A random
/// token rarely has even one.
fn made_of_words(v: &str) -> bool {
    v.split(['-', '_', '.'])
        .filter(|part| part.len() >= 4 && part.chars().all(|c| c.is_ascii_alphabetic()))
        .count()
        >= 2
}

/// Loopback and "any" addresses identify nobody.
fn not_local_ip(v: &str) -> bool {
    !(v.starts_with("127.") || v == "0.0.0.0")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn secrets(text: &str) -> String {
        Redactor::new(Scope::Secrets).redact(text).text
    }

    fn with_pii(text: &str) -> String {
        Redactor::new(Scope::SecretsAndPii).redact(text).text
    }

    /// Asserts `text` comes out as `want`, so each rule's exact cut is
    /// visible in the test.
    #[track_caller]
    fn redacts(text: &str, want: &str) {
        assert_eq!(secrets(text), want, "input: {text}");
    }

    #[track_caller]
    fn keeps(text: &str) {
        let out = Redactor::new(Scope::Secrets).redact(text);
        assert_eq!(out.text, text, "should be kept: {text}");
        assert!(out.findings.is_empty());
    }

    // Fake secrets in real formats, built at run time so secret scanners
    // don't flag this file.
    fn ghp() -> String {
        format!("ghp_{}", "aB3dE6".repeat(6))
    }

    #[test]
    fn every_pattern_compiles() {
        let specs = specs();
        for spec in &specs {
            assert!(compile(&spec.pattern).is_ok(), "{}", spec.id);
        }
        assert_eq!(RULES.len(), specs.len());
    }

    #[test]
    fn private_key_blocks() {
        let block = "-----BEGIN OPENSSH PRIVATE KEY-----\n\
                     b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ\n\
                     AAAAMwAAAAtzc2gtZWQyNTUxOQAAACBVdGhlc2VhcmU\n\
                     -----END OPENSSH PRIVATE KEY-----";
        redacts(
            &format!("$ cat id\n{block}\ndone"),
            "$ cat id\n[REDACTED:private-key]\ndone",
        );
        // RSA, PKCS#8 encrypted, PGP.
        for kind in [
            "RSA PRIVATE KEY",
            "ENCRYPTED PRIVATE KEY",
            "PGP PRIVATE KEY BLOCK",
        ] {
            let text = format!("-----BEGIN {kind}-----\nMIIEow\n-----END {kind}-----");
            redacts(&text, "[REDACTED:private-key]");
        }
        // Cut short: everything after BEGIN goes.
        redacts(
            "key:\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\nqwerty",
            "key:\n[REDACTED:private-key]",
        );
        // Only the end: the key lines above it go.
        redacts(
            "kept line\nMIIEowIBAAKCAQEAx5\nZm9vYmFyYmF6cXV4cXV1\n-----END RSA PRIVATE KEY-----\nafter",
            "kept line\n[REDACTED:private-key]\nafter",
        );
        // In a diff, lines start with `+`.
        redacts(
            "+-----BEGIN PRIVATE KEY-----\n+MIIEvQIBADANBgkq\n+-----END PRIVATE KEY-----\n",
            "+[REDACTED:private-key]\n",
        );
        keeps("-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0B\n-----END PUBLIC KEY-----");
        keeps("-----BEGIN CERTIFICATE-----\nMIIDdzCCAl+gAwIBAgIE\n-----END CERTIFICATE-----");
    }

    #[test]
    fn aws_keys() {
        redacts(
            "AWS Access Key ID [None]: AKIAIOSFODNN7EXAMPLE",
            "AWS Access Key ID [None]: [REDACTED:aws-access-key]",
        );
        redacts(
            "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "aws_secret_access_key = [REDACTED:aws-secret-key]",
        );
        redacts(
            "AWS Secret Access Key [None]: wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "AWS Secret Access Key [None]: [REDACTED:aws-secret-key]",
        );
        redacts(
            r#"{"SecretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"}"#,
            r#"{"SecretAccessKey": "[REDACTED:aws-secret-key]"}"#,
        );
        // Too short, or lowercase: not a key id.
        keeps("AKIA1234 and akiaiosfodnn7example");
        // A bare 40-character string with no name next to it.
        keeps("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");
    }

    #[test]
    fn github_gitlab_slack_stripe_google() {
        let t = ghp();
        redacts(
            &format!("remote: {t} ok"),
            "remote: [REDACTED:github-token] ok",
        );
        for prefix in ["gho_", "ghs_", "ghu_", "ghr_"] {
            redacts(
                &format!("{prefix}{}", "x9".repeat(18)),
                "[REDACTED:github-token]",
            );
        }
        redacts(
            &format!("github_pat_{}_{}", "11ABCDE".repeat(3), "z".repeat(59)),
            "[REDACTED:github-token]",
        );
        keeps("ghp_short and gh_pages");
        // Glued to a word: a colour code typed in a command line stays as
        // text (`\e[31m`), and nothing cleans it.
        redacts(
            &format!("echo -e \"\\e[31m{t}\\e[0m\""),
            "echo -e \"\\e[31m[REDACTED:github-token]\\e[0m\"",
        );
        redacts(&format!("{t}_old"), "[REDACTED:github-token]_old");
        redacts(
            &format!("printf '\\033[1mglpat-{}'", "Ab1-".repeat(5)),
            "printf '\\033[1m[REDACTED:gitlab-token]'",
        );
        redacts(
            &format!("\\e[1mxoxb-{}-{}", "1234567890", "AbCdEf123456"),
            "\\e[1m[REDACTED:slack-token]",
        );

        redacts(
            &format!("glpat-{}", "Ab1-".repeat(5)),
            "[REDACTED:gitlab-token]",
        );
        keeps("glpat-short");

        redacts(
            &format!("xoxb-{}-{}", "1234567890", "AbCdEf123456"),
            "[REDACTED:slack-token]",
        );
        redacts(
            &format!(
                "https://hooks.slack.com/services/T0{}/B0{}/{}",
                "A".repeat(8),
                "B".repeat(8),
                "c".repeat(24)
            ),
            "https://hooks.slack.com/services/[REDACTED:slack-webhook]",
        );

        redacts(
            &format!("sk_live_{}", "Zx8Qp2Lm4Vn7Rt1Ks9Wd"),
            "[REDACTED:stripe-key]",
        );
        redacts(
            &format!("rk_live_{}", "a1".repeat(12)),
            "[REDACTED:stripe-key]",
        );
        // Publishable keys are meant to be public.
        keeps(&format!("pk_live_{}", "a1".repeat(12)));

        redacts(
            &format!("key=AIza{}", "Sy".repeat(17) + "A"),
            "key=[REDACTED:google-api-key]",
        );
    }

    #[test]
    fn llm_keys_jwt_npm() {
        redacts(
            &format!(
                "ANTHROPIC_API_KEY={}",
                "sk-ant-api03-".to_string() + &"Ab9_".repeat(20)
            ),
            "ANTHROPIC_API_KEY=[REDACTED:anthropic-key]",
        );
        redacts(
            &format!("sk-proj-{}", "T3BlbkFJ".repeat(6)),
            "[REDACTED:openai-key]",
        );
        redacts(
            &format!("sk-{}", "a1B2c3".repeat(8)),
            "[REDACTED:openai-key]",
        );
        // Hyphenated words aren't keys.
        keeps("ask-for-review-and-merge-it-later and task-runner-configuration");

        let jwt = format!(
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.{}",
            "dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"
        );
        redacts(&format!("token: {jwt}"), "token: [REDACTED:jwt]");
        redacts(
            &format!("//registry.npmjs.org/:_authToken=npm_{}", "a1B2".repeat(9)),
            "//registry.npmjs.org/:_authToken=[REDACTED:npm-token]",
        );
    }

    #[test]
    fn url_passwords_keep_user_and_host() {
        redacts(
            "git clone https://user:hunter2@git.example.com/r.git",
            "git clone https://user:[REDACTED:url-password]@git.example.com/r.git",
        );
        redacts(
            "postgres://admin:p@ss:w0rd@db1:5432/app",
            "postgres://admin:[REDACTED:url-password]@db1:5432/app",
        );
        redacts(
            "a=http://u:x@h1/ b=http://v:y@h2/",
            "a=http://u:[REDACTED:url-password]@h1/ b=http://v:[REDACTED:url-password]@h2/",
        );
        // A variable reference shows how it was done and is no secret.
        keeps("https://oauth2:${CI_JOB_TOKEN}@gitlab.example.com/x.git");
        keeps("http://localhost:8080/api?user=a@b.c");
        keeps("ssh://git@github.com:22/org/repo.git");
        keeps("git@github.com:org/repo.git");
    }

    #[test]
    fn authorization_headers() {
        redacts(
            "> Authorization: Bearer abc.def-ghi",
            "> Authorization: Bearer [REDACTED:auth-header]",
        );
        redacts(
            "curl -H 'Authorization: Basic dXNlcjpwYXNz' x",
            "curl -H 'Authorization: Basic [REDACTED:auth-header]' x",
        );
        redacts(
            "sent bearer AbCdEfGhIjKlMnOpQrSt",
            "sent bearer [REDACTED:auth-header]",
        );
        keeps(r#"curl -H "Authorization: Bearer $TOKEN" x"#);
        keeps("Authorization: Bearer");
        keeps("the bearer of bad news");
    }

    #[test]
    fn command_line_passwords() {
        redacts(
            "mysql -u root -pS3cret! mydb",
            "mysql -u root -p[REDACTED:cli-password] mydb",
        );
        // `-p` alone prompts; the next word is the database.
        keeps("mysql -u root -p mydb");
        keeps("mysql -h db -P 3306 -u root -p");
        // Other programs use -p for other things.
        keeps("mkdir -p build/out && ssh -p 2222 host");
        redacts(
            "sshpass -p 'hunter2' ssh host",
            "sshpass -p '[REDACTED:cli-password]' ssh host",
        );
        redacts(
            "sshpass -phunter2 ssh -p 22 host",
            "sshpass -p[REDACTED:cli-password] ssh -p 22 host",
        );
        redacts(
            "docker login -u me -p hunter2 registry.example.com",
            "docker login -u me -p [REDACTED:cli-password] registry.example.com",
        );
        redacts(
            "redis-cli -h r -a hunter2 ping",
            "redis-cli -h r -a [REDACTED:cli-password] ping",
        );
        redacts(
            "curl -u admin:hunter2 https://x",
            "curl -u admin:[REDACTED:cli-password] https://x",
        );
        redacts(
            "tool --password hunter2 --db-password=x2 --token abc",
            "tool --password [REDACTED:cli-password] --db-password=[REDACTED:cli-password] \
             --token [REDACTED:cli-password]",
        );
        redacts(
            "openssl rsa -in k.pem -passin pass:hunter2",
            "openssl rsa -in k.pem -passin [REDACTED:cli-password]",
        );
        // Quoted values with spaces go whole, not just their first word.
        redacts(
            r#"mysql -u root -p"correct horse" db"#,
            r#"mysql -u root -p"[REDACTED:cli-password]" db"#,
        );
        redacts(
            "tool --password 'correct horse battery' --db-password=\"a b\"",
            "tool --password '[REDACTED:cli-password]' --db-password=\"[REDACTED:cli-password]\"",
        );
        redacts(
            "curl -u 'admin:correct horse' https://x",
            "curl -u 'admin:[REDACTED:cli-password]' https://x",
        );
        redacts(
            r#"docker login -u me -p "a b" r.example.com"#,
            r#"docker login -u me -p "[REDACTED:cli-password]" r.example.com"#,
        );
        keeps("docker login --password-stdin < pw && tool --token-file t --bypass x");
        keeps("psql --password --user me");
        keeps("docker run -u 1000:1000 img");
    }

    #[test]
    fn assignments() {
        redacts(
            "password=hunter2",
            "password=[REDACTED:password-assignment]",
        );
        redacts(
            "export DB_PASSWORD='a b c'",
            "export DB_PASSWORD='[REDACTED:password-assignment]'",
        );
        redacts(
            r#"{"user": "me", "password": "hunter2", "x": 1}"#,
            r#"{"user": "me", "password": "[REDACTED:password-assignment]", "x": 1}"#,
        );
        redacts(
            "  passwd: hunter2  # old one",
            "  passwd: [REDACTED:password-assignment]  # old one",
        );
        redacts(
            "MYSQL_PASS=hunter2",
            "MYSQL_PASS=[REDACTED:password-assignment]",
        );
        redacts(
            "export FOO_TOKEN=abc123def",
            "export FOO_TOKEN=[REDACTED:secret-assignment]",
        );
        redacts(
            "client_secret: s3cr3t-value",
            "client_secret: [REDACTED:secret-assignment]",
        );
        redacts(
            "?api_key=abc123&page=2",
            "?api_key=[REDACTED:secret-assignment]&page=2",
        );
        redacts(
            "X-Auth-Token: 1a2b3c4d5e",
            "X-Auth-Token: [REDACTED:secret-assignment]",
        );
        redacts(
            "<password>hunter2</password>",
            "<password>[REDACTED:secret-assignment]</password>",
        );
        // Prompts with nothing typed after them (input isn't echoed).
        keeps("Password: ");
        keeps("[sudo] password for user: ");
        keeps("Enter passphrase for key '/home/user/.ssh/id_ed25519':");
        keeps("Password:\nLast login: Mon Oct 20");
        // Messages that happen to follow a colon.
        keeps("passwd: all authentication tokens updated successfully.");
        keeps("passwd: password updated successfully");
        keeps(
            "ERROR 1045 (28000): Access denied for user 'root'@'localhost' (using password: YES)",
        );
        keeps("Access denied (using password: NO)");
        // Not secrets.
        keeps("password=$DB_PASS token=${GITHUB_TOKEN} secret=$(cat s.txt)");
        keeps("max_tokens=4096 tokenizer: bert-base-uncased bypass=1");
        keeps("token: 3\nsecret: true\npassword: null\npassword=\"\"");
        // Parser errors quote the token they choked on.
        keeps("SyntaxError: Unexpected token: ')'\nparse error: unexpected token: \"}\"");
        keeps("if password == other: and password != x");
        keeps("password_hash: x secretName: tls");
        keeps("PWD=/home/user OLDPWD=/tmp");
    }

    /// Test runners print `PASS:` lines and counts (`make check`, TAP,
    /// Go, Jest). They are results, not passwords.
    #[test]
    fn test_results_are_not_passwords() {
        keeps("# TOTAL: 3\n# PASS:  3\n# SKIP:  0\n# FAIL:  0");
        keeps("PASS: tests/foo.test\nPASS: t-parse 2 - empty input");
        keeps("test_login ... PASS: 0.2s");
        keeps("Pass: 3/5");
        keeps("pass=3 fail=0 skip=1");
        // A bare `pass` still counts with `=` or a quoted value.
        redacts("pass=hunter2", "pass=[REDACTED:password-assignment]");
        redacts(
            "PASS=hunter2 ./run",
            "PASS=[REDACTED:password-assignment] ./run",
        );
        redacts(
            r#"{"user": "me", "pass": "hunter2"}"#,
            r#"{"user": "me", "pass": "[REDACTED:password-assignment]"}"#,
        );
        redacts(
            "DB_PASS: hunter2",
            "DB_PASS: [REDACTED:password-assignment]",
        );
    }

    /// Files people `cat` while debugging access problems (found in the
    /// 2026-11-27 validation run).
    #[test]
    fn credential_files() {
        // ~/.netrc, one line or one token per line; human-style passwords
        // have no entropy to find them by.
        redacts(
            "machine api.example.com login user password correcthorse",
            "machine api.example.com login user password [REDACTED:netrc-password]",
        );
        redacts(
            "machine git.example.com\n  login deploy\n  password Tr0ub4dor\n",
            "machine git.example.com\n  login deploy\n  password [REDACTED:netrc-password]\n",
        );
        redacts(
            "machine h password p4ss account a",
            "machine h password [REDACTED:netrc-password] account a",
        );
        redacts(
            "default login anonymous password guest123",
            "default login anonymous password [REDACTED:netrc-password]",
        );
        keeps("the machine asks for a password first");
        keeps("machine learning password reset flow");
        // WireGuard: the private and preshared keys are secrets, the public
        // key isn't.
        let b64 = "Zx8Qp2Lm4Vn7Rt1Ks9Wd3Zx8Qp2Lm4Vn7Rt1Ks9Wd3a=";
        redacts(
            &format!("PrivateKey = {b64}\nPresharedKey = {b64}\nPublicKey = {b64}"),
            &format!(
                "PrivateKey = [REDACTED:secret-assignment]\nPresharedKey = [REDACTED:secret-assignment]\nPublicKey = {b64}"
            ),
        );
        // kubeconfig: client-key-data is a base64 private key.
        redacts(
            &format!("    client-key-data: {b64}\n    client-certificate-data: {b64}"),
            &format!(
                "    client-key-data: [REDACTED:secret-assignment]\n    client-certificate-data: {b64}"
            ),
        );
    }

    #[test]
    fn vault_and_hugging_face_tokens() {
        let vault = format!("hvs.CAESI{}", "Zx8Qp2Lm4Vn7Rt1Ks9Wd_-".repeat(4));
        redacts(
            &format!("$ echo {vault}\n{vault}"),
            "$ echo [REDACTED:vault-token]\n[REDACTED:vault-token]",
        );
        redacts(
            &format!("hvb.{}", "AAAAAQ".repeat(10)),
            "[REDACTED:vault-token]",
        );
        redacts(
            &format!("recovery: hvr.{}", "Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6"),
            "recovery: [REDACTED:vault-token]",
        );
        let hf = format!("hf_{}", "ZxQpLmVnRtKsWdFgHjKlZxCvBnMaSdFgHj");
        redacts(&format!("echo {hf}"), "echo [REDACTED:huggingface-token]");
        redacts(
            &format!("login with hf_{}", "aB3dE6".repeat(5) + "aB3d"),
            "login with [REDACTED:huggingface-token]",
        );
        // Names, not tokens.
        keeps("hvs.short and hvx.Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6Hj0");
        keeps("from huggingface_hub import hf_hub_download; hf_transfer");
        keeps(&format!("hf_{}", "a".repeat(34)));
    }

    /// `~/.pgpass` lines, and lines that only look like them.
    #[test]
    fn pgpass_lines() {
        redacts(
            "db.example.com:5432:app:user:Tr0ub4dor",
            "db.example.com:5432:app:user:[REDACTED:pgpass-password]",
        );
        redacts(
            "$ cat ~/.pgpass\nlocalhost:*:*:postgres:correct\\:horse\n*:5433:test_db:user:hunter2  \n",
            "$ cat ~/.pgpass\nlocalhost:*:*:postgres:[REDACTED:pgpass-password]\n*:5433:test_db:user:[REDACTED:pgpass-password]  \n",
        );
        keeps("aa:bb:cc:dd:ee:ff\n12:34:56:78:9a:bc\nfe80:0:0:0:1");
        keeps("10:20:30:40:50\n2026-12-03 10:20:30");
        keeps("src/main.rs:42:5: error: expected `;`");
        keeps("PGPASSFILE=/home/user/.pgpass");
        keeps("localhost:5432:app:user:$PGPASSWORD");
    }

    /// Key bodies without their BEGIN line, and keys alone in a file.
    #[test]
    fn bare_private_keys() {
        // `tail -n +2 id_ed25519`, PKCS#1, PKCS#8 (RSA, EC, Ed25519), SEC1.
        for body in [
            "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtz\nc2gtZWQyNTUxOQAAACBVdGhlc2VhcmVub3RyZWFsa2V5c2F0YWxsYWJjZGVmZw",
            "MIIEowIBAAKCAQEAx5Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6Hj0Kl5Zx7Cv1Bn2Mq3Wr4\nAbCdEfGhIjKlMnOpQrStUvWxYz0123456789",
            "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQDHlnHxCnYubhWf",
            "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgZx8Qp2Lm4Vn7Rt1K",
            "MC4CAQAwBQYDK2VwBCIEIFZx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6Hj0Kl5Zx7Cv1Bn2Mq",
            "MHcCAQEEIFZx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6Hj0Kl5Zx7Cv1Bn2MqoAoGCCqGSM49",
        ] {
            redacts(
                &format!("$ tail -n +2 key\n{body}\n-- more --"),
                "$ tail -n +2 key\n[REDACTED:private-key]\n-- more --",
            );
        }
        // A WireGuard key alone: `cat wg.key`, `wg genkey`.
        let wg = "Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6Hj0Kl5Zx7Cv1Bn2MqoA=";
        redacts(&format!("{wg}\n"), "[REDACTED:private-key]\n");
        // The same shape among other output is a public key in a listing.
        keeps(&format!("peer: {wg}\n  endpoint: 192.0.2.1:51820"));
        // Certificates and public keys start differently.
        keeps("MIIDdzCCAl+gAwIBAgIEZx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6Hj0Kl5Zx7Cv1Bn2Mq");
        keeps("MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAx5Zx8Qp2Lm4Vn7Rt1Ks");
        keeps("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFZx8Qp2Lm4Vn7Rt1Ks9Wd3 user@host");
    }

    /// Words near a random-looking value that say it isn't a secret
    /// (found in the 2026-11-27 validation run).
    #[test]
    fn public_keys_and_ids_are_kept() {
        keeps(
            "[    0.912345] Loaded X.509 cert 'Fedora kernel signing key: 6a1b2c3d4e5f60718293a4b5c6d7e8f901234567'",
        );
        keeps("interface: wg0\n  public key: Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6Hj0Kl5Zx7Cv1Bn2MqoA=\n  private key: (hidden)");
        keeps("publicKey=Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6 pub_key: Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6");
        keeps("new session id: 3fa9c1d2-e8b7-4a6f-9e0d-1c2b3a4f5e6d");
        keeps(r#"{"sessionId": "3fa9c1d2-e8b7-4a6f-9e0d-1c2b3a4f5e6d"}"#);
        // The same words with a secret-shaped value still count.
        redacts(
            "signing key: Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6",
            "signing key: [REDACTED:high-entropy]",
        );
        redacts(
            "API key: 3fa9c1d2-e8b7-4a6f-9e0d-1c2b3a4f5e6d",
            "API key: [REDACTED:high-entropy]",
        );
        redacts(
            "publish_token: Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6",
            "publish_token: [REDACTED:secret-assignment]",
        );
        redacts(
            "session id 3fa9c1d2e8b74a6f9e0d1c2b",
            "session id [REDACTED:high-entropy]",
        );
    }

    /// A password read by the code at run time isn't in the text.
    #[test]
    fn code_that_reads_a_password_is_kept() {
        keeps("password = getpass.getpass()");
        keeps("password = getpass()\npassword = getpass.getpass(prompt='Password: ')");
        keeps("db_password = input(\"DB password: \")");
        keeps("let password = rpassword::read_password()?;");
        keeps("PASSWORD=os.environ.get('PGPASSWORD')");
        // Parentheses inside a literal password don't make it code.
        redacts(
            "password = Pa55(word)",
            "password = [REDACTED:password-assignment]",
        );
        redacts(
            "password = \"getpass\"",
            "password = \"[REDACTED:password-assignment]\"",
        );
    }

    #[test]
    fn high_entropy_only_next_to_a_keyword() {
        redacts(
            "Your API key is: Zx8Qp2Lm4Vn7Rt1Ks9Wd",
            "Your API key is: [REDACTED:high-entropy]",
        );
        redacts(
            "STRIPE_KEY=Zx8Qp2Lm4Vn7Rt1Ks9Wd3",
            "STRIPE_KEY=[REDACTED:high-entropy]",
        );
        redacts(
            "session id 3fa9c1d2e8b74a6f9e0d",
            "session id [REDACTED:high-entropy]",
        );
        // Low entropy or no digits: a name, not a secret.
        keeps("key: configuration_management_layer");
        keeps("primary key aaaaaaaaaaaaaaaaaaaaaaaaaaaa1");
        keeps("key: /home/user/.ssh/id_ed25519_work2026");
        keeps("keyboard_layout_configuration_v2 and monkey 3fa9c1d2e8b74a6f9e0d");
        keeps("cache key: node20-linux-x64-cache\nkey=build_2026_release_candidate");
    }

    #[test]
    fn ordinary_output_survives() {
        keeps("commit 3f2a9c1d2e8b74a6f9e0d1c2b3a4f5e6d7c8b9a0\nAuthor: Juan <user@example.com>");
        keeps("[main 3f2a9c1] fix the build");
        keeps("id: 550e8400-e29b-41d4-a716-446655440000");
        keeps("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  empty.txt");
        keeps("Digest: sha256:9b2c4d1a5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b");
        keeps("integrity sha512-Zx8Qp2Lm4Vn7Rt1Ks9Wd3Zx8Qp2Lm4Vn7Rt1Ks9Wd3==");
        let png = format!(
            "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4{}\">",
            "2mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg".repeat(20)
        );
        keeps(&png);
        keeps("PING 10.0.0.1 (10.0.0.1) 56(84) bytes of data.");
        keeps("ssh user@lab-pc.example.org; mail user@example.com");
        keeps("Connecting to github.com (140.82.121.3:443)");
        keeps("--- a/etc/nginx/nginx.conf\n+++ b/etc/nginx/nginx.conf\n@@ -1,2 +1,3 @@");
    }

    #[test]
    fn pii_is_opt_in() {
        let text = "mail user@example.com from 192.168.1.20, not 127.0.0.1 or 0.0.0.0";
        keeps(text);
        assert_eq!(
            with_pii(text),
            "mail [REDACTED:email] from [REDACTED:ipv4], not 127.0.0.1 or 0.0.0.0"
        );
        // A URL password is still found, and the email rule doesn't eat
        // the placeholder.
        assert_eq!(
            with_pii("https://u:pw@host.example.com/"),
            "https://u:[REDACTED:url-password]@host.example.com/"
        );
        let out = Redactor::new(Scope::SecretsAndPii).redact("a@b.io and a@b.io");
        assert_eq!(out.findings.to_string(), "2 items (2 email)");
    }

    #[test]
    fn escape_codes_must_be_removed_first() {
        // Documents why callers redact cleaned text: a colour code in the
        // middle hides the token from the rules.
        let t = ghp();
        let coloured = format!("{}\x1b[0m{}", &t[..10], &t[10..]);
        assert_eq!(secrets(&coloured), coloured);
        let cleaned = crate::report::clean::clean(coloured.as_bytes())
            .lines
            .join("\n");
        assert_eq!(secrets(&cleaned), "[REDACTED:github-token]");
    }

    #[test]
    fn findings_count_by_rule_and_merge() {
        let r = Redactor::new(Scope::Secrets);
        let t = ghp();
        let a = r.redact(&format!("{t} {t} https://u:p@h/"));
        assert_eq!(a.findings.total(), 3);
        assert_eq!(
            a.findings.by_rule(),
            [("github-token", 2), ("url-password", 1)]
        );
        assert_eq!(
            a.findings.to_string(),
            "3 secrets (2 github-token, 1 url-password)"
        );
        let mut total = a.findings.clone();
        total.merge(&r.redact("password=x").findings);
        assert_eq!(
            total.to_string(),
            "4 secrets (2 github-token, 1 password-assignment, 1 url-password)"
        );
        assert_eq!(r.redact("nothing").findings.to_string(), "no secrets");
        assert_eq!(
            r.redact("password=x").findings.to_string(),
            "1 secret (1 password-assignment)"
        );
    }

    #[test]
    fn redacting_twice_changes_nothing_more() {
        let r = Redactor::new(Scope::Secrets);
        let once = r.redact(&format!("export GITHUB_TOKEN={} password=x", ghp()));
        assert_eq!(
            once.text,
            "export GITHUB_TOKEN=[REDACTED:github-token] password=[REDACTED:password-assignment]"
        );
        let twice = r.redact(&once.text);
        assert_eq!(twice.text, once.text);
        assert!(twice.findings.is_empty());
    }

    /// Planted secrets in many surroundings: none may survive, not even in
    /// part (the first 8 characters are looked for).
    #[test]
    fn planted_secrets_never_survive() {
        let planted = planted_secrets();
        let contexts: &[fn(&str, &str) -> String] = &[
            |name, s| format!("{name}={s}"),
            |name, s| format!("export {name}=\"{s}\""),
            |name, s| format!("{name}: {s}"),
            |name, s| format!("  \"{name}\": \"{s}\",\n"),
            |_, s| format!("line before\n{s}\nline after"),
            |_, s| format!("echo {s} | tool"),
            |_, s| format!("({s})"),
        ];
        let r = Redactor::new(Scope::Secrets);
        for (name, secret) in &planted {
            for ctx in contexts {
                let text = ctx(name, secret);
                let out = r.redact(&text).text;
                let probe = &secret[..8];
                assert!(
                    !out.contains(probe),
                    "leaked {secret:?} from {text:?}: {out:?}"
                );
            }
        }
    }

    /// Secrets in self-identifying formats, which must be found anywhere,
    /// with a name a user might give them.
    pub(crate) fn planted_secrets() -> Vec<(&'static str, String)> {
        vec![
            ("GITHUB_TOKEN", ghp()),
            ("GH", format!("github_pat_{}", "11AbCdEfG0".repeat(6))),
            ("GITLAB", format!("glpat-{}", "Xy7_Zq9-Wv".repeat(2))),
            ("SLACK", format!("xoxp-{}", "1234-5678-AbCd".repeat(2))),
            ("STRIPE", format!("sk_live_{}", "Zx8Qp2Lm4Vn7Rt1K")),
            ("GOOGLE", format!("AIza{}", "Sy9Bq2Lm4Vn7Rt1Ks8Wd3Fg6Hj0Kl5Zx7Cv")),
            ("OPENAI", format!("sk-proj-{}", "Zx8Qp2Lm4Vn7Rt1Ks9Wd".repeat(2))),
            ("CLAUDE", format!("sk-ant-api03-{}", "Zx8Qp2Lm4Vn7Rt1Ks9Wd".repeat(3))),
            ("AWS_ID", "AKIAIOSFODNN7EXAMPLE".to_string()),
            (
                "JWT",
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJqdWFuIn0.c2lnbmF0dXJlLXNpZ25hdHVyZQ"
                    .to_string(),
            ),
            ("NPM", format!("npm_{}", "Zx8Qp2Lm4Vn7Rt1Ks9Wd3Fg6Hj0Kl5Zx7Cv1")),
            ("VAULT", format!("hvs.{}", "CAESIZx8Qp2Lm4Vn7Rt1Ks9Wd".repeat(3))),
            ("HF", format!("hf_{}", "ZxQpLmVnRtKsWdFgHjKlZxCvBnMaSdFgHj")),
            (
                "KEY",
                "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAx5Zx8Qp2\n-----END RSA PRIVATE KEY-----"
                    .to_string(),
            ),
        ]
    }

    #[test]
    fn named_secrets_of_any_shape_never_survive() {
        // Passwords without a format: only their name gives them away.
        let r = Redactor::new(Scope::Secrets);
        for (text, secret) in [
            ("password=Tr0ub4dor&3", "Tr0ub4dor"),
            ("DB_PASSWORD='correct horse battery'", "correct horse"),
            ("mysql -uroot -pPa55word db", "Pa55word"),
            ("https://bob:Pa55word@h/", "Pa55word"),
            ("api_key: Pa55wordPa55word", "Pa55word"),
            ("Authorization: token Pa55wordPa55word", "Pa55word"),
        ] {
            let out = r.redact(text).text;
            assert!(!out.contains(secret), "leaked from {text:?}: {out:?}");
        }
    }

    #[test]
    fn entropy_scores() {
        assert!(entropy("aaaaaaaa") < 0.01);
        assert!(entropy("Zx8Qp2Lm4Vn7Rt1Ks9Wd") > 4.0);
        assert!(entropy("aaaaaaaaaaaaaaaaaaaaaaaaaaaa1") < MIN_ENTROPY);
        assert!(entropy("3fa9c1d2e8b74a6f9e0d") > MIN_ENTROPY);
        assert!(made_of_words("node20-linux-x64-cache"));
        assert!(!made_of_words("3fa9c1d2-e8b7-4a6f-9e0d"));
    }
}

#[cfg(test)]
mod prop_tests {
    //! Property tests, see docs/testing-properties.md.
    use super::*;
    use proptest::prelude::*;

    /// Words in which no rule can find a secret: lowercase (so no format
    /// prefix like `AKIA`) and none of the names rules look for.
    fn safe_word() -> impl Strategy<Value = String> {
        const NAMES: &[&str] = &[
            "key",
            "token",
            "secret",
            "pass",
            "auth",
            "cred",
            "cookie",
            "session",
            "sid",
            "sig",
            "salt",
            "pat",
            "bearer",
            "basic",
            "digest",
            "negotiate",
            "mysql",
            "maria",
            "sshpass",
            "docker",
            "podman",
            "buildah",
            "skopeo",
            "helm",
            "redis",
            "curl",
            "aws",
        ];
        prop_oneof![
            4 => "[a-z]{1,10}".prop_filter("a rule's name", |w| !NAMES.iter().any(|n| w.contains(n))),
            1 => "[0-9]{1,6}",
            // Ordinary output with long random-looking parts.
            1 => prop::sample::select(vec![
                "3f2a9c1d2e8b74a6f9e0d1c2b3a4f5e6d7c8b9a0",
                "550e8400-e29b-41d4-a716-446655440000",
                "sha256:9b2c4d1a5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b",
                "/home/user/src/main.rs",
                "~/.ssh/config",
                "10.0.0.1:8080",
                "user@example.com",
                "https://example.com/a?b=c",
                "make[1]:",
                "v1.2.3",
                "--verbose",
                "-p",
                "x=1",
                "id: 42",
                "[ 10%]",
                "$home",
                "…",
                "ñandú",
            ])
            .prop_map(String::from),
        ]
    }

    fn separator() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![" ", " ", "\n", "\t", ", ", " | ", "; "])
    }

    fn safe_text() -> impl Strategy<Value = String> {
        prop::collection::vec((safe_word(), separator()), 0..30)
            .prop_map(|parts| parts.into_iter().map(|(w, s)| w + s).collect())
    }

    /// A random value for a named secret. It always holds `A7`, which safe
    /// text and placeholders never do, so finding it in the output means
    /// it leaked.
    fn value() -> impl Strategy<Value = String> {
        ("[A-Za-z0-9]{2,8}", "[A-Za-z0-9]{2,8}").prop_map(|(a, b)| format!("{a}A7{b}"))
    }

    /// A secret as one rule recognises it, with the part that must not
    /// survive.
    fn secret() -> impl Strategy<Value = (String, String)> {
        let body = |re: &'static str| re.prop_map(|b: String| format!("A7{b}"));
        prop_oneof![
            (prop::sample::select(vec!["p", "o", "u", "s", "r"]), body("[A-Za-z0-9]{34,50}"))
                .prop_map(|(k, b)| (format!("gh{k}_{b}"), b)),
            body("[A-Za-z0-9_]{20,40}").prop_map(|b| (format!("github_pat_{b}"), b)),
            body("[A-Za-z0-9_-]{18,30}").prop_map(|b| (format!("glpat-{b}"), b)),
            body("[A-Za-z0-9-]{8,30}").prop_map(|b| (format!("xoxb-{b}"), b)),
            body("[A-Za-z0-9/_-]{18,40}")
                .prop_map(|b| (format!("https://hooks.slack.com/services/{b}"), b)),
            body("[A-Za-z0-9]{14,30}").prop_map(|b| (format!("sk_live_{b}"), b)),
            body("[A-Za-z0-9]{22,30}").prop_map(|b| (format!("whsec_{b}"), b)),
            body("[0-9A-Za-z_-]{33}").prop_map(|b| (format!("AIza{b}"), b)),
            body("[A-Za-z0-9_-]{18,40}").prop_map(|b| (format!("sk-ant-api03-{b}"), b)),
            body("[A-Za-z0-9_-]{18,40}").prop_map(|b| (format!("sk-proj-{b}"), b)),
            (body("[A-Za-z0-9_-]{10,20}"), "[A-Za-z0-9_-]{0,20}")
                .prop_map(|(b, sig)| (format!("eyJhbGciOiJIUzI1NiJ9.eyJ{b}.{sig}"), b)),
            body("[A-Za-z0-9]{34}").prop_map(|b| (format!("npm_{b}"), b)),
            (prop::sample::select(vec!["s", "b", "r"]), body("[A-Za-z0-9_-]{22,90}"))
                .prop_map(|(k, b)| (format!("hv{k}.{b}"), b)),
            body("[a-z]{32}").prop_map(|b| (format!("hf_{b}"), b)),
            "[A-Z0-9]{14}".prop_map(|b| (format!("AKIAA7{b}"), format!("A7{b}"))),
            body("[A-Za-z0-9/+=]{38}")
                .prop_map(|b| (format!("aws_secret_access_key = {b}"), b)),
            (body("[A-Za-z0-9+/]{14,60}"), prop::sample::select(vec!["RSA ", "EC ", "OPENSSH ", ""]))
                .prop_map(|(b, kind)| (
                    format!("-----BEGIN {kind}PRIVATE KEY-----\n{b}\nMIIEowIBAAKCAQEA\n-----END {kind}PRIVATE KEY-----"),
                    b,
                )),
            value().prop_map(|v| (format!("https://user:{v}@host.example.com/x"), v)),
            body("[A-Za-z0-9._~+/-]{14,40}").prop_map(|b| (format!("Authorization: Bearer {b}"), b)),
            (
                prop::sample::select(vec![
                    "mysql -uroot -p",
                    "sshpass -p ",
                    "docker login -u me -p ",
                    "redis-cli -h db -a ",
                    "curl -u me:",
                    "deploy --password ",
                    "tool --db-password=",
                    "gh --token ",
                    "openssl rsa -passin pass:",
                ]),
                value(),
            )
                .prop_map(|(cmd, v)| (format!("{cmd}{v}"), v)),
            (
                prop::sample::select(vec![
                    "DB_PASSWORD={}",
                    "password: {}\n",
                    "\"password\": \"{}\"",
                    "MYSQL_PASS='{}'",
                    "api_key={}",
                    "GITHUB_TOKEN={}",
                    "client_secret: \"{}\"",
                    "X-Auth-Token: {}\n",
                    "<password>{}</password>",
                ]),
                value(),
            )
                .prop_map(|(form, v)| (form.replace("{}", &v), v)),
            body("[a-z0-9]{20,30}")
                .prop_filter("random-looking", |b| high_entropy(b))
                .prop_map(|b| (format!("session id {b}"), b)),
        ]
    }

    fn scope() -> impl Strategy<Value = Scope> {
        prop::sample::select(vec![Scope::Secrets, Scope::SecretsAndPii])
    }

    /// Safe text with secrets planted in it, and the parts that must go.
    fn leaky_text() -> impl Strategy<Value = (String, Vec<String>)> {
        prop::collection::vec((safe_text(), secret(), separator()), 1..5).prop_map(|parts| {
            let mut text = String::new();
            let mut cores = Vec::new();
            for (before, (secret, core), sep) in parts {
                text.push_str(&before);
                text.push(' ');
                text.push_str(&secret);
                text.push_str(sep);
                cores.push(core);
            }
            (text, cores)
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn text_without_secrets_is_unchanged(text in safe_text()) {
            let out = Redactor::new(Scope::Secrets).redact(&text);
            prop_assert_eq!(&out.text, &text);
            prop_assert!(out.findings.is_empty(), "{}", out.findings);
        }

        #[test]
        fn a_planted_secret_never_survives(
            before in safe_text(),
            (secret, core) in secret(),
            after in safe_text(),
            sep in separator(),
            // Punctuation a secret is often quoted or ended with.
            close in prop::sample::select(vec!["", ".", ")", "\"", "'", ",", ":", "]"]),
            scope in scope(),
        ) {
            let text = format!("{before} {secret}{close}{sep}{after}");
            let out = Redactor::new(scope).redact(&text);
            prop_assert!(!out.text.contains(&core), "leaked {core:?}: {:?}", out.text);
            prop_assert!(out.findings.total() >= 1);
        }

        #[test]
        fn many_planted_secrets_never_survive((text, cores) in leaky_text(), scope in scope()) {
            let out = Redactor::new(scope).redact(&text).text;
            for core in &cores {
                prop_assert!(!out.contains(core.as_str()), "leaked {core:?}: {out:?}");
            }
        }

        #[test]
        fn redacting_is_idempotent((text, _) in leaky_text(), scope in scope()) {
            let r = Redactor::new(scope);
            let once = r.redact(&text);
            let twice = r.redact(&once.text);
            prop_assert_eq!(&twice.text, &once.text);
            prop_assert!(twice.findings.is_empty(), "{}", twice.findings);
        }

        #[test]
        fn redacting_any_text_is_idempotent(text in "\\PC{0,200}", scope in scope()) {
            let r = Redactor::new(scope);
            let once = r.redact(&text).text;
            prop_assert_eq!(r.redact(&once).text, once);
        }
    }
}
