//! Removal of credentials from text before it is logged, stored or sent to a
//! model. Known secret values are matched exactly; common credential shapes are
//! matched by pattern as a second layer.
mod assigned;
mod preview;
pub use preview::Preview;

use regex::{Captures, Regex};
use std::sync::{LazyLock, RwLock};

static KNOWN: RwLock<Vec<String>> = RwLock::new(Vec::new());
/// Stands where something was hidden.
pub const MASK: &str = "[REDACTED]";
const PRIVATE_KEY: &str = r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----";

static PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (PRIVATE_KEY, MASK),
        (r"\b(sk|pk|rk)-[A-Za-z0-9_\-]{16,}", MASK),
        (r"\bgh[pousr]_[A-Za-z0-9]{20,}", MASK),
        (r"\bxox[abprs]-[A-Za-z0-9\-]{10,}", MASK),
        (r"\bAKIA[0-9A-Z]{16}\b", MASK),
        (r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{5,}", MASK),
        (r"(?i)\b(bearer)\s+[A-Za-z0-9._~+/\-]{12,}=*", "$1 [REDACTED]"),
    ]
    .into_iter()
    .map(|(p, r)| (Regex::new(p).expect("static pattern"), r))
    .collect()
});

static BASIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b((?:authorization[\"']{0,2}\s*[:=]\s*[\"']?)?basic\s+)([A-Za-z0-9._~+/\-]{12,}=*)"#)
        .expect("static pattern")
});
static IN_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(://[^/\s:@]+:)([^/\s@]+)@").expect("static pattern"));
static KEY_BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(PRIVATE_KEY).expect("static pattern"));

/// Register an exact value. Very short values are ignored because masking them
/// would destroy unrelated text.
pub fn register(secret: &str) {
    if secret.len() < 6 {
        return;
    }
    let mut known = KNOWN.write().unwrap_or_else(|e| e.into_inner());
    if !known.iter().any(|k| k == secret) {
        known.push(secret.to_string());
        known.sort_by_key(|k| std::cmp::Reverse(k.len()));
    }
}

pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for secret in KNOWN.read().unwrap_or_else(|e| e.into_inner()).iter() {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), MASK);
        }
    }
    for (re, rep) in PATTERNS.iter() {
        if let std::borrow::Cow::Owned(s) = re.replace_all(&out, *rep) {
            out = s;
        }
    }
    // Encoded credentials are never plain words, as in "basic authentication".
    let word = |s: &str| s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
    let header = |s: &str| s.starts_with(['a', 'A']);
    let basic =
        |c: &Captures| if word(&c[2]) && !header(&c[1]) { c[0].to_string() } else { format!("{}{MASK}", &c[1]) };
    if let std::borrow::Cow::Owned(s) = BASIC.replace_all(&out, basic) {
        out = s;
    }
    let in_url = |c: &Captures| {
        if assigned::is_reference(&c[2]) { c[0].to_string() } else { format!("{}{MASK}@", &c[1]) }
    };
    if let std::borrow::Cow::Owned(s) = IN_URL.replace_all(&out, in_url) {
        out = s;
    }
    let found = assigned::values(&out);
    if !found.is_empty() {
        let (mut s, mut at) = (String::with_capacity(out.len()), 0);
        for r in found {
            s.push_str(&out[at..r.start]);
            s.push_str(MASK);
            at = r.end;
        }
        s.push_str(&out[at..]);
        out = s;
    }
    out
}

/// Hide what is only recognized over several lines, line by line, so that a
/// part of a text shows none of it and lines keep their numbers.
pub fn over_lines(text: &str) -> std::borrow::Cow<'_, str> {
    KEY_BLOCK.replace_all(text, |c: &Captures| vec![MASK; c[0].lines().count()].join("\n"))
}

/// Mask only values that are known to be secret, and only where that hides
/// nothing that a shell would act on. Also whether anything was masked.
pub fn known(text: &str) -> (String, bool) {
    let harmless = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || "_-.+=~".contains(c));
    let mut out = text.to_string();
    for secret in KNOWN.read().unwrap_or_else(|e| e.into_inner()).iter().filter(|s| harmless(s)) {
        out = out.replace(secret.as_str(), MASK);
    }
    let masked = out != text;
    (out, masked)
}

/// Redact every string inside a JSON value.
pub fn redact_json(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::String(s) => Value::String(redact(s)),
        Value::Array(a) => Value::Array(a.iter().map(redact_json).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    let sensitive = v.as_str().is_some_and(|s| assigned::sensitive_field(k, s));
                    let v = if sensitive { Value::String(MASK.into()) } else { redact_json(v) };
                    (k.clone(), v)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_known_and_patterned_secrets() {
        register("hunter2-very-secret");
        for (input, leaked) in [
            ("value hunter2-very-secret end", "hunter2"),
            ("Authorization: Bearer abcdefghijklmnop1234", "abcdefghijkl"),
            ("DB_PASSWORD=s3cr3tpw next", "s3cr3tpw"),
            (r#"{"api_key": "zzzzyyyyxxxx"}"#, "zzzzyyyy"),
            ("postgres://bob:pa55word@db/x", "pa55word"),
            ("key sk-abcdefghijklmnopqrstuv", "abcdefghijk"),
        ] {
            let out = redact(input);
            assert!(!out.contains(leaked), "{input} -> {out}");
            assert!(out.contains(MASK));
        }
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for s in ["서버 상태가 정상입니다", "tokens used: 1234", "GET /api/health 200", "secret santa party"]
        {
            assert_eq!(redact(s), s);
        }
    }

    /// Types, calls and references say where a secret comes from, not what it is.
    #[test]
    fn code_that_holds_no_value_stays_as_it_is() {
        for s in [
            "pub password: String,",
            "    pub api_key: Option<String>,",
            "secret: Secret<String>,",
            "api_key: SecretString,",
            "password: string;",
            "password: str",
            "def login(user: str, password: str = None):",
            "fn login(user: &str, password: &str) -> bool {",
            r#"let api_key = std::env::var("API_KEY")?;"#,
            r#"api_key = os.environ["API_KEY"]"#,
            r#"api_key = os.environ.get("API_KEY")"#,
            r#"const secret = process.env.CLIENT_SECRET;"#,
            r#"const secret = process.env["CLIENT_SECRET"];"#,
            "let password = read_password()?;",
            "const password = await promptPassword();",
            "self.password = password;",
            "User { password: self.password.clone(), name }",
            "login(password=password, user=user)",
            "    password=get_password(),",
            "password: ${{ secrets.DB_PASSWORD }}",
            "DB_PASSWORD=${DB_PASSWORD}",
            "DB_PASSWORD=$DB_PASSWORD",
            r#"DB_PASSWORD="${DB_PASSWORD}""#,
            "export API_KEY=$(cat /run/secrets/api_key)",
            "password: null",
            "postgres://$USER:$PASSWORD@db/x",
            "postgres://{user}:{password}@db/x",
            "// basic authentication is enough here",
            "if password == confirmation {",
            "let password = user_password",
            "    password=db_password,",
            "    password: user_password, // from the form",
            "fn open(password: DatabasePassword, user: &str)",
            "password: secrecy::SecretString",
            "password = config.db_password",
            r#"password = input("Password: ")"#,
            r#"secret = load_secret("prod/database/main")"#,
        ] {
            assert_eq!(redact(s), s);
        }
    }

    #[test]
    fn values_in_quotes_and_in_env_files_are_hidden() {
        for (s, leaked) in [
            (r#"password = "correct horse battery""#, "battery"),
            (r#"let api_key = "abcd1234efgh";"#, "abcd1234"),
            ("password: 'it is, long; and & odd'", "odd"),
            (r#"{"password": "with \"quotes\" inside"}"#, "inside"),
            (r#"{\"password\": \"hunter2hunter2\"}"#, "hunter2"),
            ("DB_PASSWORD=Summer.Rain", "Summer"),
            ("DB_PASSWORD=Summer,Rain;Snow", "Snow"),
            ("API_KEY=self.password", "self.password"),
            ("DB_PASSWORD=password", "=password"),
            ("password=Summer(24)", "Summer"),
            ("password: letmeinplease", "letmein"),
            ("password = letmein.please", "letmein"),
            ("Server=x;Password=first.last;User=y", "first"),
            ("GET /x?password=first.last&y=1", "first"),
            (r#"password: str = "hunter2hunter2""#, "hunter2"),
            (r#"let password = SecretString::from("hunter2hunter2");"#, "hunter2"),
            ("let password = SecretString::from(\n    \"hunter2hunter2\",\n);", "hunter2"),
            (r#"api_key = os.environ.get("API_KEY", "hunter2hunter2")"#, "hunter2"),
            (r#"const secret = process.env.CLIENT_SECRET || "hunter2hunter2";"#, "hunter2"),
            (r#"api_key = b"hunter2hunter2""#, "hunter2"),
            ("password := \"hunter2hunter2\"", "hunter2"),
            (r#"if password == "hunter2hunter2" {"#, "hunter2"),
            ("DB_PASSWORD=${DB_PASSWORD:-hunter2hunter2}", "hunter2"),
            ("DB_PASSWORD=$ecretSauce99", "ecretSauce"),
            ("DB_PASSWORD=$(echo hunter2hunter2)", "hunter2"),
            ("    7\tDB_PASSWORD=s3cr3tpw", "s3cr3tpw"),
            (".env:3:DB_PASSWORD=s3cr3tpw", "s3cr3tpw"),
            ("Authorization: Basic dXNlcjpwYXNzd29yZA==", "dXNlc"),
            ("postgres://bob:$ecret99@db/x", "ecret99"),
            // People choose such words.
            ("password: MySecretPassword", "MySecret"),
            ("password: ChangeMePassword\nuser: x", "ChangeMe"),
            ("password: secret.value.here", "value"),
            ("{password: supersecret}", "supersecret"),
            ("{password: MySecretPassword, user: x}", "MySecret"),
            ("password = mysecret", "mysecret"),
            ("password = my_secret_password\n[next]", "my_secret"),
            ("[db]\npassword = adminpassword\n", "adminpass"),
            ("spring.datasource.password=admin.secret", "admin"),
            ("db.password=my.secret.word", "my.secret"),
            ("host=x,password=mysecret,user=y", "mysecret"),
            ("connect(\"host=x,password=mysecret,user=y\")", "mysecret"),
            ("Server=x; Password = mysecret; User=y", "mysecret"),
            ("my password: mysecretpassword", "mysecret"),
            ("AWS_SECRET_ACCESS_KEY: AbCdEfSecretKeyAbCdEfAbCd", "AbCdEf"),
            ("secret_key: AbCdEfSecretKeyAbCdEfAbCd,", "AbCdEf"),
            (r#"password = get("hunter2hunter")"#, "hunter2"),
            (r#"password = input("hunterhunter")"#, "hunter"),
            ("Authorization: Basic abcdefghijklmnop", "abcdef"),
            (r#"{"Authorization": "Basic abcdefghijklmnop"}"#, "abcdef"),
        ] {
            let out = redact(s);
            assert!(!out.contains(leaked) && out.contains(MASK), "{s} -> {out}");
            assert_eq!(redact(&out), out, "a second time changes nothing");
        }
        register("abcdef-known-value");
        assert_eq!(redact("password: abcdef-known-value,"), "password: [REDACTED],");
        assert_eq!(redact("let x = f(abcdef-known-value);"), "let x = f([REDACTED]);");
    }

    /// The time for a line does not grow with the square of its length. No
    /// limit ends this work, and output comes from anybody.
    #[test]
    fn long_lines_take_no_longer_than_they_must() {
        for part in [
            "password=${A:-",
            "password=\\",
            "password=${{",
            "password=$(",
            "password=f(",
            "password=x",
            "PASSWORD=x",
            "password=\\\"",
            "password=r#\"'",
            "password=f('\\'\\'",
            "password=\"\"\"'''",
            "password = f(\n\n",
            "password=f(    ",
            "password: a.",
            "password: a::",
            "password={",
            "f(password=",
            "password::",
        ] {
            let s = part.repeat(400_000 / part.len());
            let start = std::time::Instant::now();
            let out = redact(&s);
            assert!(start.elapsed().as_secs() < 10, "{part:?}: {:?}", start.elapsed());
            assert!(out.len() <= s.len() * 2);
        }
        // Nothing that was not looked at is shown.
        let s = "password=\\".repeat(100_000) + "\nDB_PASSWORD=hunter2hunter2\n";
        assert!(!redact(&s).contains("hunter2"));
        // Much ordinary text is no reason to hide it.
        let s = "let password = read(\"DB_PASSWORD\")?; // and so on\n".repeat(20_000);
        assert_eq!(redact(&s), s);
    }

    /// Text is cut anywhere, and is not always ASCII.
    #[test]
    fn any_cut_of_a_text_can_be_read() {
        let s = "비밀 password: \"가나다라\" secret=${A:-나} api_key = r#\"다\"# f(\\\"라\\\") password = x.get('마', \"바사아자\") {";
        for (i, _) in s.char_indices() {
            let (a, b) = (redact(&s[..i]), redact(&s[i..]));
            assert!(!a.contains("가나다라\""), "{a}");
            redact(&format!("{b}{a}"));
        }
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assigned_tokens_and_credentials() {
        let mut missed = vec![];
        for key in [
            "API_TOKEN",
            "GITHUB_TOKEN",
            "NPM_TOKEN",
            "SLACK_BOT_TOKEN",
            "TOKEN",
            "MY_TOKEN",
            "refresh_token",
            "token",
            "botToken",
            "bot-TokEN",
            "SERVICE_KEY",
            "credential",
            "CREDENTIALS",
            "clientCredentials",
            "access_token",
            "auth_token",
            "DB_PASSWORD",
            "APP_SECRET",
            "API_KEY",
            "PRIVATE_KEY",
            "passwd",
        ] {
            for input in [
                format!("{key}=fake987654"),
                format!("{key}: fake987654"),
                format!("'{key}': 'fake987654'"),
                format!(r#""{key}": "fake987654""#),
                format!(r#"{key} = "fake987654""#),
            ] {
                if redact(&input).contains("fake987654") {
                    missed.push(input);
                }
            }
            if redact_json(&json!([{(key):"fake987654"}]))[0][key] != MASK {
                missed.push(format!("json {key}"));
            }
        }
        assert!(missed.is_empty(), "{missed:?}");
        for s in ["ghp_abcdefghijklmnopqrstuv", "sk-abcdefghijklmnopqrstu"] {
            assert_eq!(redact(s), MASK);
        }
    }

    #[test]
    fn credential_assignments_and_streams() {
        let mut leaks = vec![];
        for (name, value) in [
            ("STRIPE_KEY", "synthetic"),
            ("ENCRYPTION_KEY", "synthetic"),
            ("DB_PASS", "testpass"),
            ("redis_pass", "testpass"),
            ("PASSPHRASE", "synthetic"),
            ("passphrase", "synthetic"),
            ("TOKEN_GITHUB", "synthetic"),
            ("TOKEN_BUILD_SERVER", "synthetic"),
            ("CUSTOM_VENDOR_KEY", "Fake1234567890abcd"),
            ("CLOUD_KEY", "abcdef0123456789"),
        ] {
            let assignment = format!("{name}={value}");
            let json = json!([{(name):value}]);
            if redact(&assignment) != format!("{name}={MASK}")
                || redact_json(&json)[0][name] != MASK
                || redact(&json.to_string()).contains(value)
            {
                leaks.push(name);
            }
            let mut preview = Preview::default();
            let streamed: String = assignment.chars().map(|c| preview.push(&c.to_string())).collect();
            if !format!("{name}=").starts_with(&streamed) {
                leaks.push(name);
            }
        }
        assert!(leaks.is_empty(), "{leaks:?}");
        assert_eq!(redact(r#"PASSPHRASE="a fake sentence""#), r#"PASSPHRASE="[REDACTED]""#);
        assert_eq!(redact("TOKEN_GITHUB=${TOKEN_GITHUB:-synthetic}"), "TOKEN_GITHUB=${TOKEN_GITHUB:-[REDACTED]}");
    }

    #[test]
    fn ambiguous_environment_names_are_not_always_credentials() {
        for name in [
            "PRIMARY_KEY",
            "FOREIGN_KEY",
            "SORT_KEY",
            "PUBLIC_KEY",
            "SSH_PUBLIC_KEY",
            "key",
            "max_tokens",
            "token_count",
            "TOKEN_COUNT",
            "TOKEN_LIMIT",
            "custom_key",
            "BYPASS",
        ] {
            let value = "Fake1234567890abcd";
            let s = format!("{name}={value}");
            let json = json!({(name):value});
            assert_eq!(redact(&s), s);
            assert_eq!(redact_json(&json), json);
        }
        for name in ["STRIPE_KEY", "DB_PASS", "PASSPHRASE", "TOKEN_GITHUB", "CUSTOM_KEY"] {
            let json = json!({(name):"${ENV_TOKEN_123456789}"});
            assert_eq!(redact_json(&json), json);
        }
        for s in [
            "CUSTOM_KEY=city",
            "CUSTOM_KEY=some_field_name_here",
            "CUSTOM_KEY=1234567890123456",
            "pub passphrase: String,",
            "db_pass: str",
            "TOKEN_GITHUB: Option<String>",
            "let passphrase = read_passphrase()?",
            "const STRIPE_KEY = process.env.STRIPE_KEY;",
            "DB_PASS=${DB_PASS}",
            "TOKEN_GITHUB=${{ secrets.TOKEN_GITHUB }}",
            "CUSTOM_KEY=${APP_TOKEN_123456}",
        ] {
            assert_eq!(redact(s), s);
        }
    }

    #[test]
    fn token_usage_types_and_non_secret_keys() {
        for s in [
            "max_tokens=4096",
            "tokens used: 1234",
            "input_tokens=8912",
            "token_count=1234",
            "tokenizer=example",
            "token: String",
            "token: str",
            "let token = next_token()?",
            "process.env.GITHUB_TOKEN",
            "${GITHUB_TOKEN}",
            "${{ secrets.GITHUB_TOKEN }}",
            "token = process.env.GITHUB_TOKEN",
            "TOKEN=${GITHUB_TOKEN}",
            "token: ${{ secrets.GITHUB_TOKEN }}",
        ] {
            assert_eq!(redact(s), s);
        }
        // A key can name an index, order or field.
        for name in [
            "PRIMARY_KEY",
            "FOREIGN_KEY",
            "SORT_KEY",
            "key",
            "tokenizer",
            "token_count",
            "max_tokens",
            "input_tokens",
            "notatoken",
        ] {
            let s = format!("{name}=value");
            assert_eq!(redact(&s), s);
            let v = json!({(name):"value"});
            assert_eq!(redact_json(&v), v);
        }
    }
}
