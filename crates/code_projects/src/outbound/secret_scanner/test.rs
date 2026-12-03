use super::*;

// Credential-shaped values are assembled at runtime so this file never holds
// one and the repository's own secret hooks stay quiet.
fn joined(parts: &[&str]) -> Vec<u8> {
    parts.concat().into_bytes()
}

#[test]
fn known_key_formats_are_refused() {
    let samples = [
        joined(&["-----BEGIN RSA ", "PRIVATE KEY-----\nMIIE"]),
        joined(&["AK", "IA", "ABCDEFGHIJKLMNOP"]),
        joined(&["gh", "p_", &"a1B2".repeat(9)]),
        joined(&["sk", "_live_", &"Zx9".repeat(8)]),
        joined(&["sk-", "ant-", &"api03Q".repeat(5)]),
        joined(&["AI", "za", &"Sy7_k".repeat(7)]),
        joined(&["xo", "xb-", "1234567890-abcdef"]),
        joined(&["https://user:", "hunter22", "@db.internal/app"]),
    ];
    for sample in samples {
        assert!(
            contains_secret(&sample),
            "{}",
            String::from_utf8_lossy(&sample)
        );
    }
}

#[test]
fn random_values_assigned_to_credential_names_are_refused() {
    let value = "q8Zr3Lp0Xv7Nw2Ks5Bt9";
    for line in [
        format!("const API_KEY = \"{value}\";"),
        format!("\"clientSecret\": \"{value}\""),
        format!("DB_PASSWORD={value}"),
    ] {
        assert!(contains_secret(line.as_bytes()), "{line}");
    }
}

#[test]
fn ordinary_code_passes() {
    for line in [
        "const token = process.env.API_TOKEN;",
        "export const PASSWORD_FIELD_NAME = 'password_confirmation_input';",
        "let secret = await env.SECRETS.get(\"stripe\");",
        "// rotate the api key in settings",
        "const apiKey = \"aaaaaaaaaaaaaaaaaaaaaaaa\";",
        "fn main() { println!(\"hello\"); }",
    ] {
        assert!(!contains_secret(line.as_bytes()), "{line}");
    }
    assert!(!contains_secret(&[0, 159, 146, 150, 255]));
}

#[tokio::test]
async fn scanner_refuses_the_whole_change_set_and_ignores_deletes() {
    let clean = FileChange {
        path: "src/main.js".into(),
        content: Some(b"export default {}".to_vec()),
    };
    let deleted = FileChange {
        path: "old.js".into(),
        content: None,
    };
    assert!(
        PatternSecretScanner
            .scan(&[clean.clone(), deleted], "tidy up")
            .await
            .is_ok()
    );
    let leaked = FileChange {
        path: ".env".into(),
        content: Some(joined(&["AWS_KEY=AK", "IA", "ABCDEFGHIJKLMNOP"])),
    };
    assert!(matches!(
        PatternSecretScanner
            .scan(&[clean.clone(), leaked], "add env")
            .await,
        Err(Error::Invalid(_))
    ));
    // A credential in the version message or in a file path is refused too,
    // even on a deletion.
    let key = String::from_utf8(joined(&["AK", "IA", "ABCDEFGHIJKLMNOP"])).unwrap();
    assert!(matches!(
        PatternSecretScanner
            .scan(&[clean.clone()], &format!("rotate {key}"))
            .await,
        Err(Error::Invalid(_))
    ));
    let named = FileChange {
        path: format!("keys/{key}.txt"),
        content: None,
    };
    assert!(matches!(
        PatternSecretScanner.scan(&[clean, named], "remove").await,
        Err(Error::Invalid(_))
    ));
}

#[test]
fn urls_of_any_scheme_with_a_password_are_refused() {
    let password = ["Tr0ub4", "dor", "&3x"].concat();
    for scheme in [
        "postgres",
        "postgresql",
        "redis",
        "rediss",
        "mongodb+srv",
        "amqp",
        "mysql",
        "https",
        "ftp",
    ] {
        let url = format!("{scheme}://app:{password}@db.internal:5432/main");
        assert!(contains_secret(url.as_bytes()), "{url}");
    }
    // An empty user, as Redis writes it.
    let url = format!("redis://:{password}@cache.internal:6379");
    assert!(contains_secret(url.as_bytes()), "{url}");
    for url in [
        "postgres://user:password@localhost:5432/app",
        "postgres://postgres:postgres@localhost/app",
        "redis://:${REDIS_PASSWORD}@cache:6379",
        "mongodb+srv://<user>:<password>@cluster.example.net",
        "amqp://guest:changeme@rabbit:5672",
        "https://example.com:8443/path@v2",
        "http://localhost:3000/users/me@example.com",
        "see https://example.com/a and mail me@example.com",
    ] {
        assert!(!contains_secret(url.as_bytes()), "{url}");
    }
}

#[test]
fn short_passwords_assigned_to_credential_names_are_refused() {
    let value = ["Summ", "er", "2026!"].concat();
    for line in [
        format!("const password = \"{value}\";"),
        format!("db_password: '{value}'"),
        format!("\"secret\": \"{value}\""),
        format!("ADMIN_PWD=`{value}`"),
        format!("auth.token = \"{value}\""),
    ] {
        assert!(contains_secret(line.as_bytes()), "{line}");
    }
}

#[test]
fn placeholders_labels_and_names_are_not_passwords() {
    for line in [
        "password: \"changeme\"",
        "password = \"<your-password>\"",
        "password = \"${DB_PASSWORD}\"",
        "password = \"$DB_PASSWORD\"",
        "secret: \"xxxxxxxxxxxx\"",
        "password: \"********\"",
        "token = \"{{ api_token }}\"",
        "password: \"Enter your password\"",
        "passwordLabel = \"Passw0rd!label\"",
        "tokenUrl = \"https://example.com/oauth/token\"",
        "secret: \"settings.secret_key\"",
        "token: \"auth_token_storage\"",
        "password: \"required\"",
        "<input type=\"password\" name=\"password\" autocomplete=\"current-password\">",
        "const token = \"short1!\";",
        "secret = \"aaaa1111\"",
    ] {
        assert!(!contains_secret(line.as_bytes()), "{line}");
    }
}
