use super::super::breach::{BreachFields, FollowUp, ReviseInput};
use super::super::breach_pdf;
use super::*;
use crate::actions::breach;
use crate::brand::Kit;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

fn test_kit() -> Kit {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
    Kit::load(
        &root,
        "default",
        include_str!("../../../../web/locales/en-GB.ftl"),
    )
    .unwrap()
}

fn decompress_stream(raw: &[u8]) -> Option<String> {
    let mut decoder = flate2::read::ZlibDecoder::new(raw);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).ok()?;
    String::from_utf8(out).ok()
}

fn parse_pdf_objects(pdf: &[u8]) -> HashMap<u32, String> {
    let text = String::from_utf8_lossy(pdf);
    let mut objects = HashMap::new();
    let mut pos = 0;
    while let Some(rel) = text[pos..].find(" 0 obj") {
        let obj_end = pos + rel;
        let line_start = text[..obj_end].rfind(['\n', '\r']).map_or(0, |i| i + 1);
        if let Ok(id) = text[line_start..obj_end].trim().parse::<u32>()
            && let Some(end_rel) = text[obj_end..].find("endobj")
        {
            objects.insert(id, text[obj_end..obj_end + end_rel].to_owned());
            pos = obj_end + end_rel + 6;
            continue;
        }
        pos = obj_end + 6;
    }
    objects
}

fn parse_cmap(stream: &str) -> HashMap<u16, String> {
    let mut map = HashMap::new();
    let decode_utf16_hex = |hex_str: &str| -> String {
        let units: Vec<u16> = hex_str
            .as_bytes()
            .chunks(4)
            .filter_map(|c| {
                std::str::from_utf8(c)
                    .ok()
                    .and_then(|s| u16::from_str_radix(s, 16).ok())
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    let mut lines = stream.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line.ends_with("beginbfchar") {
            for entry in lines.by_ref() {
                if entry == "endbfchar" {
                    break;
                }
                let parts: Vec<&str> = entry.split_whitespace().collect();
                if parts.len() == 2
                    && let (Some(src), Some(dst)) = (
                        parts[0].strip_prefix('<').and_then(|s| s.strip_suffix('>')),
                        parts[1].strip_prefix('<').and_then(|s| s.strip_suffix('>')),
                    )
                    && let Ok(cid) = u16::from_str_radix(src, 16)
                {
                    map.insert(cid, decode_utf16_hex(dst));
                }
            }
        } else if line.ends_with("beginbfrange") {
            for entry in lines.by_ref() {
                if entry == "endbfrange" {
                    break;
                }
                let parts: Vec<&str> = entry.split_whitespace().collect();
                if parts.len() == 3
                    && let (Some(lo), Some(hi), Some(dst)) = (
                        parts[0].strip_prefix('<').and_then(|s| s.strip_suffix('>')),
                        parts[1].strip_prefix('<').and_then(|s| s.strip_suffix('>')),
                        parts[2].strip_prefix('<').and_then(|s| s.strip_suffix('>')),
                    )
                    && let (Ok(lo), Ok(hi), Ok(start)) = (
                        u16::from_str_radix(lo, 16),
                        u16::from_str_radix(hi, 16),
                        u32::from_str_radix(dst, 16),
                    )
                {
                    for (offset, cid) in (lo..=hi).enumerate() {
                        if let Some(ch) = char::from_u32(start + offset as u32) {
                            map.insert(cid, ch.to_string());
                        }
                    }
                }
            }
        }
    }
    map
}

fn object_stream_bytes(pdf: &[u8], obj_id: u32) -> Option<Vec<u8>> {
    let marker = format!("{obj_id} 0 obj");
    let start = pdf
        .windows(marker.len())
        .position(|w| w == marker.as_bytes())?;
    let body = &pdf[start..];
    let stream_rel = body.windows(6).position(|w| w == b"stream")?;
    let mut s = stream_rel + 6;
    if body.get(s) == Some(&b'\r') {
        s += 1;
    }
    if body.get(s) == Some(&b'\n') {
        s += 1;
    }
    let end_rel = body[s..].windows(9).position(|w| w == b"endstream")?;
    Some(body[s..s + end_rel].to_vec())
}

fn ref_after(text: &str, key: &str) -> Option<u32> {
    let idx = text.find(key)? + key.len();
    text[idx..].split_whitespace().next()?.parse::<u32>().ok()
}

fn extract_pdf_text(pdf: &[u8]) -> String {
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(String::from_utf8_lossy(pdf).trim_end().ends_with("%%EOF"));

    let objects = parse_pdf_objects(pdf);
    let mut font_cmaps: HashMap<String, HashMap<u16, String>> = HashMap::new();
    for obj_text in objects.values() {
        if let Some(font_pos) = obj_text.find("/Font") {
            let after_font = obj_text[font_pos + 5..].trim_start();
            if let Some(section) = after_font.strip_prefix("<<") {
                let end = section.find(">>").unwrap_or(section.len());
                for entry in section[..end].split('/').skip(1) {
                    let mut parts = entry.split_whitespace();
                    if let (Some(name), Some(id_str)) = (parts.next(), parts.next())
                        && let Ok(font_obj_id) = id_str.parse::<u32>()
                        && let Some(font_obj) = objects.get(&font_obj_id)
                        && let Some(cmap_id) = ref_after(font_obj, "/ToUnicode")
                        && let Some(raw) = object_stream_bytes(pdf, cmap_id)
                        && let Some(cmap_text) = decompress_stream(&raw)
                    {
                        font_cmaps.insert(name.to_owned(), parse_cmap(&cmap_text));
                    }
                }
            }
        }
    }

    let mut extracted = String::new();
    let mut obj_ids: Vec<u32> = objects.keys().copied().collect();
    obj_ids.sort_unstable();
    for id in obj_ids {
        let Some(raw) = object_stream_bytes(pdf, id) else {
            continue;
        };
        let Some(stream) = decompress_stream(&raw) else {
            continue;
        };
        if !stream.contains("BT") {
            continue;
        }
        let mut active_font = String::new();
        let bytes = stream.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'/' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && !bytes[end].is_ascii_whitespace() && bytes[end] != b'/' {
                    end += 1;
                }
                let candidate = &stream[start..end];
                if font_cmaps.contains_key(candidate) {
                    active_font = candidate.to_owned();
                }
                i = end;
                continue;
            }
            if bytes[i] == b'(' {
                i += 1;
                let mut raw_glyphs = Vec::new();
                while i < bytes.len() && bytes[i] != b')' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        match bytes[i] {
                            b'n' => raw_glyphs.push(b'\n'),
                            b'r' => raw_glyphs.push(b'\r'),
                            b't' => raw_glyphs.push(b'\t'),
                            b'b' => raw_glyphs.push(0x08),
                            b'f' => raw_glyphs.push(0x0c),
                            b'0'..=b'7' => {
                                let mut val = bytes[i] - b'0';
                                for _ in 0..2 {
                                    if i + 1 < bytes.len() && (b'0'..=b'7').contains(&bytes[i + 1])
                                    {
                                        i += 1;
                                        val = val * 8 + (bytes[i] - b'0');
                                    }
                                }
                                raw_glyphs.push(val);
                            }
                            other => raw_glyphs.push(other),
                        }
                    } else {
                        raw_glyphs.push(bytes[i]);
                    }
                    i += 1;
                }
                if let Some(cmap) = font_cmaps.get(&active_font) {
                    for &pair in raw_glyphs.as_chunks::<2>().0 {
                        let cid = u16::from_be_bytes(pair);
                        if let Some(s) = cmap.get(&cid) {
                            extracted.push_str(s);
                        }
                    }
                }
            } else if bytes[i] == b'T' && bytes.get(i + 1) == Some(&b'm') {
                extracted.push('\n');
            }
            i += 1;
        }
    }
    extracted
}

fn assert_safe_pdf_bytes(pdf: &[u8]) {
    // Strip binary stream payloads so compressed font bytes cannot trigger false matches.
    let mut header_bytes = Vec::with_capacity(pdf.len());
    let mut i = 0;
    while i < pdf.len() {
        if let Some(rel) = pdf[i..].windows(6).position(|w| w == b"stream") {
            header_bytes.extend_from_slice(&pdf[i..i + rel]);
            let after = i + rel + 6;
            if let Some(end_rel) = pdf[after..].windows(9).position(|w| w == b"endstream") {
                i = after + end_rel + 9;
                continue;
            }
        }
        header_bytes.extend_from_slice(&pdf[i..]);
        break;
    }
    let raw = String::from_utf8_lossy(&header_bytes);
    for forbidden in [
        "/URI",
        "/JavaScript",
        "/JS",
        "/Launch",
        "/GoToR",
        "/SubmitForm",
        "/ImportData",
        "/EmbeddedFiles",
        "/RichMedia",
    ] {
        // A PDF name ends at a delimiter. The random font subset tag (`/JSVIHK+Font`) must
        // not be read as the `/JS` action key.
        let whole_name = |pos: usize| {
            !raw[pos + forbidden.len()..]
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_alphanumeric() || matches!(next, '+' | '-' | '_'))
        };
        if let Some(pos) = raw
            .match_indices(forbidden)
            .map(|(pos, _)| pos)
            .find(|pos| whole_name(*pos))
        {
            let lo = pos.saturating_sub(24);
            let hi = (pos + 40).min(raw.len());
            panic!("unexpected PDF token {forbidden} near {:?}", &raw[lo..hi]);
        }
    }
}

#[test]
fn pdf_safety_scan_distinguishes_font_subset_names_from_action_keys() {
    let safe = b"%PDF-1.7\n1 0 obj\n<< /Type /Font /BaseFont /JSVIHK+DejaVuSans >>\nendobj\n\
                 2 0 obj\n<< /Type /Font /BaseFont /JSUATZ+LiberationSans >>\nendobj\n";
    assert_safe_pdf_bytes(safe);
    for unsafe_pdf in [
        // Isolate the key so an earlier /JavaScript match cannot hide a regression.
        b"%PDF-1.7\n1 0 obj\n<< /JS (sample) >>\nendobj\n".as_slice(),
        b"%PDF-1.7\n1 0 obj\n<< /JS(sample) >>\nendobj\n".as_slice(),
        b"%PDF-1.7\n1 0 obj\n<< /OpenAction << /S /JavaScript /JS (app.alert(1)) >> >>\nendobj\n"
            .as_slice(),
        b"%PDF-1.7\n1 0 obj\n<< /OpenAction << /S /JavaScript /JS(app.alert(1)) >> >>\nendobj\n"
            .as_slice(),
    ] {
        assert!(std::panic::catch_unwind(|| assert_safe_pdf_bytes(unsafe_pdf)).is_err());
    }
}

async fn grant_settings(pool: &PgPool, scope: &str) {
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings',$1 FROM role",
    )
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

fn fields(aware_at: &str) -> BreachFields {
    BreachFields {
        aware_at: aware_at.to_owned(),
        incident_started_at: Some("2026-12-19T22:00:00Z".to_owned()),
        incident_ended_at: None,
        title: "Payroll file sent to the wrong team".to_owned(),
        nature: vec!["confidentiality".to_owned()],
        description: "A payroll spreadsheet went to a distribution list that was too wide."
            .to_owned(),
        systems_affected: vec!["email".to_owned()],
        data_categories: vec!["pay details".to_owned(), "names".to_owned()],
        approx_data_subjects: Some(40),
        approx_records: Some(40),
        likely_consequences: "Colleagues saw pay they should not have seen.".to_owned(),
        containment: "Message recalled and recipients asked to delete it.".to_owned(),
        remediation: None,
        processing_role: "controller".to_owned(),
        controller_contact: None,
        privacy_contact: "privacy@example.invalid".to_owned(),
        risk_assessment: "risk".to_owned(),
        authority_decision: "pending".to_owned(),
        authority_rationale: None,
        authority_notified_at: None,
        authority_reference: None,
        individuals_decision: "pending".to_owned(),
        individuals_rationale: None,
        individuals_notified_at: None,
        individuals_reference: None,
        status: "open".to_owned(),
        owner_id: ACTOR,
        review_due_on: Some("2026-12-23".to_owned()),
        follow_ups: vec![FollowUp {
            action: "Restrict the distribution list".to_owned(),
            due_on: "2026-12-30".to_owned(),
            done: false,
        }],
    }
}

/// An instant relative to the database clock, in UTC (`Z`) or written at +05:30.
async fn when(pool: &PgPool, offset: &str, kolkata: bool) -> String {
    let sql = if kolkata {
        "SELECT to_char((clock_timestamp() + $1::interval) AT TIME ZONE 'Asia/Kolkata',
                        'YYYY-MM-DD\"T\"HH24:MI:SS') || '+05:30'"
    } else {
        "SELECT to_char((clock_timestamp() + $1::interval) AT TIME ZONE 'UTC',
                        'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')"
    };
    sqlx::query_scalar(sql)
        .bind(offset)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn tally(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM breach_incident),
                (SELECT count(*) FROM breach_incident_revision),
                (SELECT count(*) FROM event WHERE kind LIKE 'breach.%'),
                (SELECT count(*) FROM audit_entry WHERE action LIKE 'core.breach_%')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn record_revise_history_and_export(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;

    // Aware five days ago, written in a +05:30 zone: a late entry.
    let local = when(&pool, "-5 days", true).await;
    let id = breach::record(&ctx, fields(&local)).await.unwrap();
    assert_eq!(tally(&pool).await, (1, 1, 1, 1));
    let listed = breach::list(&ctx).await.unwrap();
    assert_eq!(listed.len(), 1);
    let utc_original = listed[0].aware_at.clone();
    assert!(utc_original.ends_with('Z'));
    // The window closes 72 hours after the instant, whatever zone it was written in.
    let due: String = sqlx::query_scalar(
        "SELECT to_char(($1::timestamptz + interval '72 hours') AT TIME ZONE 'UTC',
                        'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .bind(&local)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(listed[0].review_due_at, due);
    assert!(listed[0].late_entry, "recorded after the window closed");

    // Correct the awareness time: the original survives, the correction is an event.
    let mut corrected = fields(&when(&pool, "-4 days", false).await);
    corrected.status = "under_review".to_owned();
    corrected.authority_decision = "notify".to_owned();
    corrected.authority_rationale =
        Some("Pay data reached people with no need to see it.".to_owned());
    corrected.authority_notified_at = Some(when(&pool, "-1 hour", false).await);
    corrected.authority_reference = Some("ICO-REF-001".to_owned());
    breach::revise(
        &ctx,
        ReviseInput {
            id: id.parse().unwrap(),
            fields: corrected,
        },
    )
    .await
    .unwrap();
    let after = &breach::list(&ctx).await.unwrap()[0];
    assert_eq!(after.aware_at_original, utc_original);
    assert_ne!(after.aware_at, utc_original);
    assert_eq!(after.authority_reference.as_deref(), Some("ICO-REF-001"));
    assert_eq!(tally(&pool).await, (1, 2, 3, 2));
    let corrections: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='breach.awareness_corrected'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(corrections, 1);

    let history = breach::history(&ctx, id.parse().unwrap()).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].revision_no, 2);
    assert!(history[0].snapshot.contains("under_review"));
    assert!(history[1].snapshot.contains("\"pending\""));
    // The revision time is the server's clock, not the awareness time.
    assert_ne!(history[1].created_at, utc_original);

    let csv = breach::export_csv(&ctx).await.unwrap();
    assert!(csv.contains("Payroll file sent to the wrong team"));
    assert!(csv.contains("ICO-REF-001"));
    assert!(csv.contains("Restrict the distribution list (due 2026-12-30, open)"));

    let kit = test_kit();
    let pdf = breach::export_pdf(&ctx, &kit).await.unwrap();
    assert_safe_pdf_bytes(&pdf);
    let pdf_text = extract_pdf_text(&pdf);
    assert!(pdf_text.contains("Payroll file sent to the wrong team"));
    assert!(pdf_text.contains("ICO-REF-001"));
    assert!(pdf_text.contains("Restrict the distribution list (due 2026-12-30, open)"));
    assert!(pdf_text.contains(&after.aware_at_original));
    assert!(pdf_text.contains(&after.review_due_at));
    assert!(pdf_text.contains(&kit.text("vendor-credit").unwrap()));

    let exports: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.breach_export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exports, 2);
    // Recording a breach never queues mail or a notification.
    let outbound: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind NOT LIKE 'breach.%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(outbound, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn review_clock_flags_late_entry_only(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    // The same instant in two zones gives the same deadline, and a fresh entry is not late.
    let utc = when(&pool, "-2 hours", false).await;
    breach::record(&ctx, fields(&utc)).await.unwrap();
    let listed = breach::list(&ctx).await.unwrap();
    assert!(!listed[0].late_entry);
    assert_eq!(listed[0].aware_at, utc);
    // An awareness time in the future is refused.
    assert_eq!(
        breach::record(&ctx, fields(&when(&pool, "1 day", false).await)).await,
        Err(ActionError::Invalid)
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_register_requires_all_scope_and_leaves_no_trace_when_refused(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let valid = || fields("2026-12-20T05:00:00Z");
    let kit = test_kit();
    assert_eq!(
        breach::record(&ctx, valid()).await,
        Err(ActionError::Denied)
    );
    assert!(matches!(breach::list(&ctx).await, Err(ActionError::Denied)));
    assert!(matches!(
        breach::export_csv(&ctx).await,
        Err(ActionError::Denied)
    ));
    assert!(matches!(
        breach::export_pdf(&ctx, &kit).await,
        Err(ActionError::Denied)
    ));
    for scope in ["team", "own"] {
        sqlx::query("DELETE FROM role_grant")
            .execute(&pool)
            .await
            .unwrap();
        grant_settings(&pool, scope).await;
        assert_eq!(
            breach::record(&ctx, valid()).await,
            Err(ActionError::Denied)
        );
        assert!(matches!(breach::list(&ctx).await, Err(ActionError::Denied)));
        assert!(matches!(
            breach::export_pdf(&ctx, &kit).await,
            Err(ActionError::Denied)
        ));
    }
    assert_eq!(tally(&pool).await, (0, 0, 0, 0));

    // The same request succeeds once All scope is granted.
    sqlx::query("DELETE FROM role_grant")
        .execute(&pool)
        .await
        .unwrap();
    grant_settings(&pool, "all").await;
    let id: Uuid = breach::record(&ctx, valid())
        .await
        .unwrap()
        .parse()
        .unwrap();

    // A person without the capability is refused at the history and export boundary too.
    let outsider = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    assert!(matches!(
        breach::history(&outsider, id).await,
        Err(ActionError::Denied)
    ));
    assert!(matches!(
        breach::export_csv(&outsider).await,
        Err(ActionError::Denied)
    ));
    assert!(matches!(
        breach::export_pdf(&outsider, &kit).await,
        Err(ActionError::Denied)
    ));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_register_is_company_scoped(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES (gen_random_uuid(),$1,'Other','UTC','GBP',1,'GB') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    let foreign = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO breach_incident (id,created_by,company_id,aware_at_original,aware_at,title,
            nature,description,systems_affected,data_categories,likely_consequences,containment,
            processing_role,privacy_contact,risk_assessment,authority_decision,
            individuals_decision,status,owner_id)
         VALUES ($1,$2,$3,now(),now(),'Other company breach',ARRAY['integrity'],'d',ARRAY['s'],
            ARRAY['c'],'l','c','controller','p@example.invalid','unlikely','pending','pending',
            'open',$2)",
    )
    .bind(foreign)
    .bind(ACTOR)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    assert!(breach::list(&ctx).await.unwrap().is_empty());
    let kit = test_kit();
    let pdf = breach::export_pdf(&ctx, &kit).await.unwrap();
    let pdf_text = extract_pdf_text(&pdf);
    assert!(!pdf_text.contains("Other company breach"));
    assert!(pdf_text.contains(&kit.text("breach-pdf-empty").unwrap()));
    assert_eq!(
        breach::history(&ctx, foreign).await.err(),
        Some(ActionError::NotFound)
    );
    assert_eq!(
        breach::revise(
            &ctx,
            ReviseInput {
                id: foreign,
                fields: fields("2026-12-20T05:00:00Z"),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    // An owner from another company is refused, too.
    let stranger: Uuid = sqlx::query_scalar(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES (gen_random_uuid(),$1,$2,'Stranger','stranger@example.invalid','active') RETURNING id",
    )
    .bind(other)
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut foreign_owner = fields("2026-12-20T05:00:00Z");
    foreign_owner.owner_id = stranger;
    assert_eq!(
        breach::record(&ctx, foreign_owner).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM breach_incident_revision")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_validation_refuses_identifiers_and_inconsistent_decisions(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    type Change = Box<dyn Fn(&mut BreachFields)>;
    let cases: Vec<(&str, Change)> = vec![
        (
            "email in narrative",
            Box::new(|f| f.description = "Sent to jo@example.com".into()),
        ),
        (
            "phone in consequences",
            Box::new(|f| f.likely_consequences = "Call 07700 900123".into()),
        ),
        (
            "identifier in category",
            Box::new(|f| f.data_categories = vec!["jo@example.com".into()]),
        ),
        (
            "identifier in follow-up",
            Box::new(|f| f.follow_ups[0].action = "Email jo@example.com".into()),
        ),
        (
            "identifier in reference",
            Box::new(|f| {
                f.authority_decision = "notify".into();
                f.authority_rationale = Some("r".into());
                f.authority_notified_at = Some("2026-12-20T06:00:00Z".into());
                f.authority_reference = Some("jo@example.com".into());
            }),
        ),
        (
            "no offset",
            Box::new(|f| f.aware_at = "2026-12-20T09:00:00".into()),
        ),
        (
            "impossible date",
            Box::new(|f| f.aware_at = "2026-02-30T09:00:00Z".into()),
        ),
        ("negative count", Box::new(|f| f.approx_records = Some(-1))),
        ("bad nature", Box::new(|f| f.nature = vec!["lost".into()])),
        (
            "decision without rationale",
            Box::new(|f| f.authority_decision = "no_notify".into()),
        ),
        (
            "notified date without decision to notify",
            Box::new(|f| f.authority_notified_at = Some("2026-12-20T06:00:00Z".into())),
        ),
        (
            "processor without controller",
            Box::new(|f| f.processing_role = "processor".into()),
        ),
        (
            "ends before it starts",
            Box::new(|f| f.incident_ended_at = Some("2026-12-19T01:00:00Z".into())),
        ),
        (
            "bad follow-up date",
            Box::new(|f| f.follow_ups[0].due_on = "30/12/2026".into()),
        ),
    ];
    for (name, change) in cases {
        let mut input = fields("2026-12-20T05:00:00Z");
        change(&mut input);
        assert_eq!(
            breach::record(&ctx, input).await,
            Err(ActionError::Invalid),
            "{name}"
        );
    }
    assert_eq!(tally(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_revisions_and_evidence_cannot_be_rewritten(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    breach::record(&ctx, fields("2026-12-20T05:00:00Z"))
        .await
        .unwrap();
    for statement in [
        "UPDATE breach_incident_revision SET snapshot='{}'::jsonb",
        "DELETE FROM breach_incident_revision",
        "TRUNCATE breach_incident_revision",
        "UPDATE breach_incident SET aware_at_original=now()",
        "UPDATE breach_incident SET recorded_at=now()",
        "DELETE FROM breach_incident",
    ] {
        assert!(
            sqlx::query(statement).execute(&pool).await.is_err(),
            "{statement}"
        );
    }
    assert_eq!(tally(&pool).await, (1, 1, 1, 1));
}

/// A pool whose connections act as the deployed `app` role, after the grants in
/// `deploy/init-app.sh` have been applied (twice, as a repeated install would).
pub(super) async fn app_pool(pool: &PgPool) -> PgPool {
    let script = include_str!("../../../../../deploy/init-app.sh");
    let grants = script
        .split_once("ALTER ROLE app PASSWORD :'app_password';")
        .and_then(|(_, rest)| rest.split_once("\nSQL\n)"))
        .map(|(grants, _)| grants)
        .unwrap();
    // The role belongs to the cluster, so parallel tests may create it at once.
    let _ = sqlx::query("CREATE ROLE app LOGIN").execute(pool).await;
    for _ in 0..2 {
        sqlx::raw_sql(grants).execute(pool).await.unwrap();
    }
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_deployed_app_role_can_run_the_breach_register_but_not_rewrite_it(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    let app = app_pool(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: ctx.session_hash,
    };

    let when_ = when(&pool, "-5 days", false).await;
    let id: Uuid = breach::record(&ctx, fields(&when_))
        .await
        .unwrap()
        .parse()
        .unwrap();
    let mut changed = fields(&when(&pool, "-4 days", false).await);
    changed.status = "under_review".to_owned();
    breach::revise(
        &ctx,
        ReviseInput {
            id,
            fields: changed,
        },
    )
    .await
    .unwrap();
    assert_eq!(breach::list(&ctx).await.unwrap().len(), 1);
    assert_eq!(breach::history(&ctx, id).await.unwrap().len(), 2);
    assert!(
        breach::export_csv(&ctx)
            .await
            .unwrap()
            .contains("Payroll file")
    );
    assert_eq!(tally(&pool).await, (1, 2, 3, 3));

    // Append-only and evidence columns stay out of the app's reach.
    for statement in [
        "UPDATE breach_incident_revision SET snapshot='{}'::jsonb",
        "DELETE FROM breach_incident_revision",
        "TRUNCATE breach_incident_revision",
        "DELETE FROM breach_incident",
        "UPDATE breach_incident SET aware_at_original=now()",
        "UPDATE breach_incident SET recorded_at=now()",
        "UPDATE breach_incident SET company_id=company_id",
    ] {
        assert!(
            sqlx::query(statement).execute(&app).await.is_err(),
            "{statement}"
        );
    }
    assert_eq!(tally(&pool).await, (1, 2, 3, 3));

    // Company scope holds for the app role too.
    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES (gen_random_uuid(),$1,'Other','UTC','GBP',1,'GB') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO breach_incident (id,created_by,company_id,aware_at_original,aware_at,title,
            nature,description,systems_affected,data_categories,likely_consequences,containment,
            processing_role,privacy_contact,risk_assessment,authority_decision,
            individuals_decision,status,owner_id)
         VALUES ($1,$2,$3,now(),now(),'Other',ARRAY['integrity'],'d',ARRAY['s'],ARRAY['c'],'l',
            'c','controller','p@example.invalid','unlikely','pending','pending','open',$2)",
    )
    .bind(Uuid::now_v7())
    .bind(ACTOR)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    let kit = test_kit();
    assert_eq!(breach::list(&ctx).await.unwrap().len(), 1);
    let app_pdf = breach::export_pdf(&ctx, &kit).await.unwrap();
    assert_safe_pdf_bytes(&app_pdf);
    let app_pdf_text = extract_pdf_text(&app_pdf);
    assert!(app_pdf_text.contains("Payroll file sent to the wrong team"));
    assert!(!app_pdf_text.contains("Other"));
    let outsider_app = Ctx {
        pool: &app,
        session_hash: &[9; 32],
    };
    assert!(matches!(
        breach::history(&outsider_app, id).await,
        Err(ActionError::Denied)
    ));
    assert!(matches!(
        breach::export_pdf(&outsider_app, &kit).await,
        Err(ActionError::Denied)
    ));
    assert_eq!(tally(&pool).await, (2, 2, 3, 4));
    // The app really is the narrow role: it cannot read the audit `before` and `after` columns.
    let who: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&app)
        .await
        .unwrap();
    assert_eq!(who, "app");
    assert!(
        sqlx::query("SELECT * FROM audit_entry")
            .execute(&app)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_pdf_renders_non_ascii_safely_without_markup_or_external_resolution(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    let kit = test_kit();

    // Non-ASCII individual identifiers are still refused by validation.
    let mut bad = fields("2026-12-20T05:00:00Z");
    bad.description = "Envoyé par erreur à jo.müller@example.invalid".into();
    assert_eq!(breach::record(&ctx, bad).await, Err(ActionError::Invalid));

    // Apply a realistic non-ASCII company display name override.
    sqlx::query(
        "INSERT INTO brand_override (id,created_by,company_id,display_name)
         SELECT gen_random_uuid(),$1,company_id,'Müller & Sørensen GmbH' FROM person WHERE id=$1",
    )
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();

    // Realistic synthetic UK/EU non-ASCII incident plus markup-like literals that must stay inert.
    let mut non_ascii = fields(&when(&pool, "-2 hours", false).await);
    non_ascii.title = "Paie Müller — Łódź / Zürich (£12 500 / €14 200)".into();
    non_ascii.description = "Accès erroné aux relevés de congés à München & Kraków. Literal tokens: #import \"evil:0.1.0\" #read(\"/etc/passwd\") <script>alert(1)</script> =SUM(A1:A2)".into();
    non_ascii.data_categories = vec![
        "Données de rémunération".into(),
        "Références de congés".into(),
    ];
    non_ascii.likely_consequences =
        "Exposition limitée — aucune donnée bancaire divulguée (€0 / £0).".into();
    non_ascii.containment = "Accès révoqué à 09:15 CET; journaux vérifiés.".into();
    non_ascii.remediation = Some("Vérification trimestrielle des droits d’accès.".into());
    non_ascii.follow_ups = vec![FollowUp {
        action: "Former l’équipe paie à Łódź et Zürich".into(),
        due_on: "2026-12-30".into(),
        done: false,
    }];

    let id: Uuid = breach::record(&ctx, non_ascii)
        .await
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(breach::history(&ctx, id).await.unwrap().len(), 1);

    let pdf = breach::export_pdf(&ctx, &kit).await.unwrap();
    assert_safe_pdf_bytes(&pdf);
    let raw = String::from_utf8_lossy(&pdf);
    assert!(!raw.contains("root:x:0:0"));

    let text = extract_pdf_text(&pdf);
    for expected in [
        "Müller & Sørensen GmbH",
        "Paie Müller — Łódź / Zürich (£12",
        "€14",
        "München & Kraków",
        "#import",
        "#read",
        "<script>alert(1)</script>",
        "=SUM(A1:A2)",
        "Données de rémunération",
        "Former l’équipe paie à Łódź et Zürich",
        "Page 1 of ",
    ] {
        assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
    }
    assert_eq!(tally(&pool).await, (1, 1, 1, 2));
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_entry WHERE action='core.breach_export'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_pdf_enforces_bounded_resources_without_false_audits(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    let kit = test_kit();
    breach::record(&ctx, fields("2026-12-20T05:00:00Z"))
        .await
        .unwrap();
    breach::record(&ctx, fields("2026-12-20T04:00:00Z"))
        .await
        .unwrap();
    assert_eq!(tally(&pool).await, (2, 2, 2, 2));

    // Exceeding the page cap fails cleanly with ActionError::TooLarge and records no audit or event.
    assert_eq!(
        breach::export_pdf_with_limits(&ctx, &kit, 1, breach_pdf::MAX_PDF_BYTES).await,
        Err(ActionError::TooLarge)
    );
    assert_eq!(tally(&pool).await, (2, 2, 2, 2));

    // Exceeding the byte cap fails cleanly with ActionError::TooLarge and records no audit or event.
    assert_eq!(
        breach::export_pdf_with_limits(&ctx, &kit, breach_pdf::MAX_PDF_PAGES, 256).await,
        Err(ActionError::TooLarge)
    );
    assert_eq!(tally(&pool).await, (2, 2, 2, 2));
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_entry WHERE action='core.breach_export'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );

    // Control characters, BOM and private-use codepoints are stripped safely.
    assert_eq!(
        breach_pdf::sanitize_pdf_text("A\u{0000}\u{FEFF}\u{E001}B\r\nC\tD"),
        "AB\nC D"
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_pdf_verifies_source_company_concurrency_and_kit_print_colours(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    let kit = test_kit();
    breach::record(&ctx, fields("2026-12-20T05:00:00Z"))
        .await
        .unwrap();

    // Source-company mismatch at audit time is refused with zero export audit entries.
    assert_eq!(
        breach::verify_export_action(&ctx, Uuid::now_v7(), 1).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_entry WHERE action='core.breach_export'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );

    // Print colours come from the validated kit + brand override rather than hardcoded constants.
    sqlx::query(
        "INSERT INTO brand_override (id,created_by,company_id,accent_colour)
         SELECT gen_random_uuid(),$1,company_id,'#1d4ed8' FROM person WHERE id=$1",
    )
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    let pdf = breach::export_pdf(&ctx, &kit).await.unwrap();
    let streams: String = parse_pdf_objects(&pdf)
        .into_keys()
        .filter_map(|id| object_stream_bytes(&pdf, id))
        .filter_map(|raw| decompress_stream(&raw))
        .collect::<Vec<_>>()
        .join("\n");
    // #1d4ed8 -> 29/255 ≈ 0.1137, 78/255 ≈ 0.3058, 216/255 ≈ 0.8470
    assert!(
        streams.contains("0.1137") && streams.contains("0.847"),
        "expected kit accent override colour in PDF streams"
    );

    // Bounded concurrent exports complete cleanly without starving or failing.
    let (r1, r2, r3, r4, r5, r6) = tokio::join!(
        breach::export_pdf(&ctx, &kit),
        breach::export_pdf(&ctx, &kit),
        breach::export_pdf(&ctx, &kit),
        breach::export_pdf(&ctx, &kit),
        breach::export_pdf(&ctx, &kit),
        breach::export_pdf(&ctx, &kit),
    );
    for res in [r1, r2, r3, r4, r5, r6] {
        assert!(res.unwrap().starts_with(b"%PDF-"));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_entry WHERE action='core.breach_export'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        7
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn breach_pdf_holds_semaphore_across_cancellation_and_refuses_without_slot(pool: PgPool) {
    use std::sync::Arc;
    use tokio::sync::{Semaphore, oneshot};

    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;
    let kit = test_kit();
    breach::record(&ctx, fields("2026-12-20T05:00:00Z"))
        .await
        .unwrap();

    // Even when 0 render permits are available, an unauthorized caller is refused immediately.
    let zero_slots = Arc::new(Semaphore::new(0));
    let outsider = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    assert_eq!(
        breach::export_pdf_with_semaphore(&outsider, &kit, &zero_slots, None).await,
        Err(ActionError::Denied)
    );

    // With 1 slot, cancelling the async future mid-render keeps the permit held inside
    // `spawn_blocking` until the blocking work finishes, blocking concurrent callers.
    let slots = Arc::new(Semaphore::new(1));
    let (entered_tx, entered_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();

    {
        let first = breach::export_pdf_with_semaphore(
            &ctx,
            &kit,
            &slots,
            Some(Box::new(move || {
                let _ = entered_tx.send(());
                let _ = release_rx.blocking_recv();
            })),
        );
        tokio::select! {
            biased;
            res = first => panic!("first export should have blocked until released, got {res:?}"),
            _ = entered_rx => {
                assert_eq!(slots.available_permits(), 0);
            }
        }
    }
    // Dropping `first` (simulating HTTP disconnect) must NOT release the permit early.
    tokio::task::yield_now().await;
    assert_eq!(slots.available_permits(), 0);
    assert!(slots.clone().try_acquire_owned().is_err());

    // A second caller must wait while the cancelled task's blocking closure still owns the permit.
    let pool_b = pool.clone();
    let hash_b = *ctx.session_hash;
    let kit_b = test_kit();
    let slots_b = Arc::clone(&slots);
    let second = tokio::spawn(async move {
        let ctx_b = Ctx {
            pool: &pool_b,
            session_hash: &hash_b,
        };
        breach::export_pdf_with_semaphore(&ctx_b, &kit_b, &slots_b, None).await
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(!second.is_finished());
    assert_eq!(slots.available_permits(), 0);

    // Release the blocking work; the permit frees and the second export succeeds cleanly.
    release_tx.send(()).unwrap();
    let pdf = second.await.unwrap().unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    assert_eq!(slots.available_permits(), 1);

    // Only the completed second export wrote an audit row; the cancelled one wrote nothing.
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_entry WHERE action='core.breach_export'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn awareness_correction_crosses_late_boundary_preserving_record_time(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_settings(&pool, "all").await;

    let cases = [
        ("-72:01:00", true, "-71:59:00", false),
        ("-71:59:00", false, "-72:01:00", true),
    ];
    let mut ids = Vec::new();
    let mut last_aware = String::new();
    let mut last_recorded = String::new();

    for (initial_offset, initial_late, corrected_offset, corrected_late) in cases {
        let initial_aware = when(&pool, initial_offset, false).await;
        let id: Uuid = breach::record(&ctx, fields(&initial_aware))
            .await
            .unwrap()
            .parse()
            .unwrap();
        let before_rows = breach::list(&ctx).await.unwrap();
        let before = before_rows
            .iter()
            .find(|row| row.id == id.to_string())
            .unwrap();
        assert_eq!(before.late_entry, initial_late);
        assert_eq!(before.aware_at_original, initial_aware);
        let original_recorded_at = before.recorded_at.clone();

        let corrected_aware = when(&pool, corrected_offset, false).await;
        breach::revise(
            &ctx,
            ReviseInput {
                id,
                fields: fields(&corrected_aware),
            },
        )
        .await
        .unwrap();

        let after_rows = breach::list(&ctx).await.unwrap();
        let after = after_rows
            .iter()
            .find(|row| row.id == id.to_string())
            .unwrap();
        let expected_due: String = sqlx::query_scalar(
            "SELECT to_char(($1::timestamptz + interval '72 hours') AT TIME ZONE 'UTC',
                            'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
        )
        .bind(&corrected_aware)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(after.aware_at_original, initial_aware);
        assert_eq!(after.aware_at, corrected_aware);
        assert_eq!(after.recorded_at, original_recorded_at);
        assert_eq!(after.late_entry, corrected_late);
        assert_eq!(after.review_due_at, expected_due);

        let revisions = breach::history(&ctx, id).await.unwrap();
        assert_eq!(revisions.len(), 2);
        let rev2: serde_json::Value = serde_json::from_str(&revisions[0].snapshot).unwrap();
        let rev1: serde_json::Value = serde_json::from_str(&revisions[1].snapshot).unwrap();
        assert_eq!(rev2["aware_at_original"], rev1["aware_at_original"]);
        assert_eq!(rev2["recorded_at"], rev1["recorded_at"]);
        assert_ne!(rev2["aware_at"], rev1["aware_at"]);

        ids.push(id);
        last_aware = corrected_aware;
        last_recorded = original_recorded_at;
    }

    // Revising other fields without changing awareness emits no awareness correction event.
    let last_id = *ids.last().unwrap();
    let mut status_only = fields(&last_aware);
    status_only.status = "under_review".to_owned();
    breach::revise(
        &ctx,
        ReviseInput {
            id: last_id,
            fields: status_only,
        },
    )
    .await
    .unwrap();
    let after_status_rows = breach::list(&ctx).await.unwrap();
    let after_status = after_status_rows
        .iter()
        .find(|row| row.id == last_id.to_string())
        .unwrap();
    assert_eq!(after_status.aware_at, last_aware);
    assert_eq!(after_status.recorded_at, last_recorded);
    assert!(after_status.late_entry);

    assert_eq!(tally(&pool).await, (2, 5, 7, 5));
    let event_counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE kind = 'breach.recorded'),
                count(*) FILTER (WHERE kind = 'breach.revised'),
                count(*) FILTER (WHERE kind = 'breach.awareness_corrected')
         FROM event",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(event_counts, (2, 3, 2));

    let audit_counts: (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE action = 'core.breach_record'),
                count(*) FILTER (WHERE action = 'core.breach_revise')
         FROM audit_entry",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_counts, (2, 3));
}
