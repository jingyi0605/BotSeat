//! Cross-platform push envelope test vectors (Swift / Kotlin / TypeScript reuse the fixture).
//!
//! Regenerate with `BOTSEAT_WRITE_PUSH_VECTORS=1 cargo test -p botseat-core --test push_envelope_vectors`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::push::{PushEnvelopeError, PushEnvelopePlain, open, seal};
use serde_json::{Value, json};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/push_envelope_vectors.json"
);

type Case = (String, [u8; 32], u32, String, [u8; 12], PushEnvelopePlain);

fn cases() -> Vec<Case> {
    let key_a: [u8; 32] = std::array::from_fn(|i| i as u8);
    let key_b: [u8; 32] = std::array::from_fn(|i| 0xff - i as u8);
    vec![
        (
            "message_ascii".into(),
            key_a,
            1,
            "0".repeat(64),
            [0u8; 12],
            PushEnvelopePlain {
                v: 1,
                kind: "message".into(),
                title: "Research Bot".into(),
                body: "Summary ready: 3 findings".into(),
                channel_id: Some("0193f2b4-0000-7000-8000-000000000001".into()),
                message_id: Some("0193f2b4-0000-7000-8000-000000000002".into()),
                thread_id: None,
                outcome_id: None,
                decision_id: None,
                sent_at: "2026-12-30T08:00:00Z".into(),
            },
        ),
        (
            "decision_unicode".into(),
            key_b,
            3,
            "ab".repeat(32),
            std::array::from_fn(|i| (i * 17) as u8),
            PushEnvelopePlain {
                v: 1,
                kind: "decision".into(),
                title: "写作助手 ✍️".into(),
                body: "需要你确认：是否发布这篇文章？".into(),
                channel_id: Some("0193f2b4-0000-7000-8000-000000000010".into()),
                message_id: None,
                thread_id: Some("0193f2b4-0000-7000-8000-000000000011".into()),
                outcome_id: None,
                decision_id: Some("0193f2b4-0000-7000-8000-000000000012".into()),
                sent_at: "2026-12-30T09:30:00+08:00".into(),
            },
        ),
    ]
}

fn build() -> Value {
    let vectors: Vec<Value> = cases()
        .into_iter()
        .map(|(name, key, kv, scope, nonce, plain)| {
            let enc = seal(&key, kv, &scope, &nonce, &plain).unwrap();
            json!({
                "name": name,
                "keyBase64": STANDARD.encode(key),
                "keyVersion": kv,
                "scope": scope,
                "aad": format!("botseat-push-v1:{scope}:{kv}"),
                "nonceBase64": STANDARD.encode(nonce),
                "enc": enc,
                "plain": plain,
            })
        })
        .collect();
    json!({
        "description": "BotSeat push envelope v1 test vectors. AES-256-GCM, enc = base64url_nopad(nonce[12] || ciphertext || tag[16]), AAD = \"botseat-push-v1:\" || scope || \":\" || keyVersion. Decrypting `enc` with `keyBase64` must yield JSON equal to `plain`.",
        "vectors": vectors,
    })
}

#[test]
fn fixture_matches_and_decrypts() {
    let expected = build();
    if std::env::var_os("BOTSEAT_WRITE_PUSH_VECTORS").is_some() {
        let text = serde_json::to_string_pretty(&expected).unwrap() + "\n";
        std::fs::write(FIXTURE, text).unwrap();
    }
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    assert_eq!(fixture, expected, "fixture out of date; regenerate");
    for v in fixture["vectors"].as_array().unwrap() {
        let key = STANDARD.decode(v["keyBase64"].as_str().unwrap()).unwrap();
        let kv = v["keyVersion"].as_u64().unwrap() as u32;
        let scope = v["scope"].as_str().unwrap();
        let plain = open(&key, kv, scope, v["enc"].as_str().unwrap()).unwrap();
        assert_eq!(serde_json::to_value(&plain).unwrap(), v["plain"]);
        assert_eq!(
            open(&key, kv + 1, scope, v["enc"].as_str().unwrap()),
            Err(PushEnvelopeError::Decrypt)
        );
    }
}
