use super::{parse_entity, parse_revision_contents, parse_statement_for_verification};
use serde_json::json;

#[test]
fn the_selected_statement_keeps_all_reference_snaks_and_redirect_identity() {
    let body = json!({"entities":{"Q99":{
        "labels":{"fr":{"value":"Sujet"}},
        "sitelinks":{"enwiki":{"title":"Unused"}},
        "statements":{
            "P1":[{"id":"first"},{
                "id":"second","rank":"preferred",
                "references":[{"snaks":{
                    "P854":[{"datavalue":{"value":"https://example.test/record"}}],
                    "P813":[{"snaktype":"somevalue"}]
                }}]
            }],
            "P2":[{"id":"other","extra":"unrelated"}]
        }
    }}})
    .to_string();
    let full = parse_entity("Q1", body.as_bytes()).unwrap();
    let project = |guid, language| {
        parse_statement_for_verification("Q1", body.as_bytes(), "P1", guid, language).unwrap()
    };
    let (subject, chosen) = project(Some("second"), "en").unwrap();
    assert_eq!(subject, "Q99");
    assert_eq!(Some(&chosen), full.statement("P1", Some("second")));
    assert_eq!(chosen.references[0].snaks.len(), 2);
    assert_eq!(
        chosen.references[0].urls().next(),
        Some("https://example.test/record")
    );
    let (subject, first) = project(None, "fr").unwrap();
    assert_eq!(subject, "Sujet");
    assert_eq!(Some(&first), full.statement("P1", None));
    assert!(project(Some("missing"), "en").is_none());
}

#[test]
fn unrelated_malformed_claims_still_fail_validation() {
    let body = br#"{"claims":{"P1":[{}],"P2":[{"mainsnak":false}]}}"#;
    let err = parse_statement_for_verification("Q1", body, "P1", None, "en").unwrap_err();
    assert_eq!(
        err.to_string(),
        parse_entity("Q1", body).unwrap_err().to_string()
    );
}

#[test]
fn only_visible_main_slot_strings_are_returned() {
    let text = "π".repeat(32_768);
    let body = json!({"query":{"pages":[{"revisions":[
        {"revid":1,"slots":{"main":{"content":text,"contentmodel":null}}},
        {"revid":2,"slots":{"main":{"texthidden":true}}},
        {"revid":3,"slots":{"other":{"content":"unrelated"}}},
        {"revid":4,"slots":{"main":{"content":false}}},
        {"revid":5,"slots":{"main":{"content":""}}}
    ]}]}})
    .to_string();
    let result = parse_revision_contents(body.as_bytes()).unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(result[&1].content, text);
    assert_eq!(result[&1].content_model, None);
    assert!(result[&5].content.is_empty());
}
