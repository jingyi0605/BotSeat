//! Real PostgreSQL 17 integration test for `botseat migrate export` & `botseat migrate import`
//! using `botseat-db`'s real 83-table schema and `Portable Archive v1` (with key re-encryption).
//!
//! Run via ephemeral PG17 container:
//!   `bash scripts/test-db.sh -p botseat-cli --test migrate_pg17`

use std::io::Write;
use std::process::{Command, Stdio};

use botseat_db::{PgPoolFactory, decrypt_secret, encrypt_secret, run_migrations};
use sqlx::Row;

fn botseat_bin() -> &'static str {
    env!("CARGO_BIN_EXE_botseat")
}

#[tokio::test]
async fn migrate_export_and_import_with_secret_rotation_on_real_pg17() {
    let Ok(base_url) = std::env::var("TEST_DATABASE_URL") else {
        // Skip silently when not launched via `bash scripts/test-db.sh` (ordinary `cargo test`).
        return;
    };
    assert_eq!(
        std::env::var("BOTSEAT_TEST_DB_EPHEMERAL").as_deref(),
        Ok("1"),
        "Refusing to run PG17 migrate test outside ephemeral test-db.sh container"
    );

    let src_pool = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let report = run_migrations(&src_pool).await.unwrap();
    assert_eq!(
        report.table_count,
        botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
    );

    // Seed a user, an encrypted inference_provider secret, and an event row.
    let src_secret = "source-secret-0123456789abcdef0123456789abcdef";
    let dst_secret = "target-secret-fedcba9876543210fedcba9876543210";
    let enc_creds =
        encrypt_secret(src_secret.as_bytes(), b"{\"apiKey\":\"sk-test-migrate\"}").unwrap();

    sqlx::query(
        "INSERT INTO public.users (id, username, password_hash, password_algo) VALUES ($1, $2, $3, 'argon2id')",
    )
    .bind("u_mig_1")
    .bind("alice_mig")
    .bind("$argon2id$stub")
    .execute(&src_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO public.inference_providers (id, display_name, api_format, base_url, auth_kind, credentials_enc) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind("prov_mig_1")
    .bind("OpenAI")
    .bind("openai-responses")
    .bind("https://api.openai.com/v1")
    .bind("api-key")
    .bind(&enc_creds)
    .execute(&src_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO public.events (sequence, topic, entity_id, payload) VALUES (42, 'bot.created', 'b1', '{}'::jsonb)",
    )
    .execute(&src_pool)
    .await
    .unwrap();

    // Create a fresh second database in the same ephemeral PG17 container as import target.
    let dst_db_name = "botseat_test_import_target";
    sqlx::query(&format!("DROP DATABASE IF EXISTS {dst_db_name}"))
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE {dst_db_name}"))
        .execute(&src_pool)
        .await
        .unwrap();
    let mut parsed_url = url::Url::parse(&base_url).unwrap();
    parsed_url.set_path(&format!("/{dst_db_name}"));
    let dst_url = parsed_url.to_string();

    let tmp = tempfile::tempdir().unwrap();
    let archive_path = tmp.path().join("migration.tar.gz");

    // 1. Run REAL `botseat migrate export`.
    let export_out = Command::new(botseat_bin())
        .arg("--dir")
        .arg(tmp.path())
        .env("BOTSEAT_AUTH_SECRET", src_secret)
        .args([
            "migrate",
            "export",
            "--output",
            &archive_path.display().to_string(),
            "--database-url",
            &base_url,
            "--source-kind",
            "v2",
        ])
        .output()
        .unwrap();
    assert!(
        export_out.status.success(),
        "export failed: {}",
        String::from_utf8_lossy(&export_out.stderr)
    );
    let export_json: serde_json::Value = serde_json::from_slice(&export_out.stdout).unwrap();
    assert_eq!(
        export_json["tablesExported"],
        botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
    );
    assert!(archive_path.is_file());

    // 2. Run REAL `botseat migrate import --source-secret-stdin` into fresh DB under DIFFERENT target secret.
    let mut import_child = Command::new(botseat_bin())
        .arg("--dir")
        .arg(tmp.path())
        .env("BOTSEAT_AUTH_SECRET", dst_secret)
        .args([
            "migrate",
            "import",
            "--archive",
            &archive_path.display().to_string(),
            "--source-secret-stdin",
            "--database-url",
            &dst_url,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    import_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(src_secret.as_bytes())
        .unwrap();
    let import_out = import_child.wait_with_output().unwrap();
    assert!(
        import_out.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );
    let import_json: serde_json::Value = serde_json::from_slice(&import_out.stdout).unwrap();
    assert_eq!(import_json["reencryptedFields"], 1);
    assert_eq!(import_json["maxEventSequence"], 42);

    // 3. Verify imported database data and decrypted secret under the NEW target secret!
    let dst_pool = PgPoolFactory::connect_test(&dst_url).await.unwrap();
    let user_row = sqlx::query("SELECT username FROM public.users WHERE id = 'u_mig_1'")
        .fetch_one(&dst_pool)
        .await
        .unwrap();
    assert_eq!(user_row.get::<String, _>("username"), "alice_mig");

    let prov_row = sqlx::query(
        "SELECT credentials_enc FROM public.inference_providers WHERE id = 'prov_mig_1'",
    )
    .fetch_one(&dst_pool)
    .await
    .unwrap();
    let reenc_bytes: Vec<u8> = prov_row.get("credentials_enc");
    let plain = decrypt_secret(dst_secret.as_bytes(), &reenc_bytes).unwrap();
    assert_eq!(plain, b"{\"apiKey\":\"sk-test-migrate\"}");

    // 4. Verify `botseat migrate discover` emits valid schemaVersion=1 JSON.
    let disc_out = Command::new(botseat_bin())
        .arg("--dir")
        .arg(tmp.path())
        .args(["migrate", "discover"])
        .output()
        .unwrap();
    assert!(
        disc_out.status.success(),
        "discover failed: {}",
        String::from_utf8_lossy(&disc_out.stderr)
    );
    let disc_json: serde_json::Value = serde_json::from_slice(&disc_out.stdout).unwrap();
    assert_eq!(disc_json["schemaVersion"], 1);
    assert!(disc_json["instances"].is_array());
}
