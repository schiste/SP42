//! Narrow projections of `MediaWiki` `formatversion=2` replies.

use serde::Deserialize;
use sp42_core::ActionError;
use std::num::NonZeroU64;

#[derive(Deserialize)]
struct Response<T> {
    query: Query<T>,
}

#[derive(Deserialize)]
struct Query<T> {
    pages: Vec<Page<T>>,
}

#[derive(Deserialize)]
struct Page<T> {
    revisions: Vec<T>,
}

#[derive(Deserialize)]
struct Revision {
    revid: NonZeroU64,
}

#[derive(Deserialize)]
struct Content {
    slots: Slots,
}

#[derive(Deserialize)]
struct Slots {
    main: MainSlot,
}

#[derive(Deserialize)]
struct MainSlot {
    content: String,
}

// Keep missing-field codes for valid JSON with an absent or malformed payload.
// Never interpolate the response body or a serde data error into a client error.
fn first_revision<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    operation: &str,
    missing: &str,
    code: &str,
    title: &str,
) -> Result<T, ActionError> {
    let response = match serde_json::from_slice::<Response<T>>(bytes) {
        Ok(response) => Some(response),
        Err(error) if error.is_data() => None,
        Err(_) => {
            return Err(ActionError::Execution {
                message: format!("{operation} JSON failed: invalid JSON"),
                code: None,
                http_status: None,
                retryable: false,
            });
        }
    };
    response
        .and_then(|r| r.query.pages.into_iter().next())
        .and_then(|page| page.revisions.into_iter().next())
        .ok_or_else(|| ActionError::Execution {
            message: format!("{missing}: {title}"),
            code: Some(code.to_owned()),
            http_status: None,
            retryable: false,
        })
}

pub(crate) fn latest(bytes: &[u8], title: &str) -> Result<u64, ActionError> {
    first_revision::<Revision>(
        bytes,
        "latest-revision",
        "no current revision found for",
        "missing-revision",
        title,
    )
    .map(|r| r.revid.get())
}

pub(crate) fn wikitext(bytes: &[u8], title: &str) -> Result<String, ActionError> {
    first_revision::<Content>(
        bytes,
        "page",
        "page content not found for",
        "missing-content",
        title,
    )
    .map(|r| r.slots.main.content)
}

#[derive(Deserialize)]
struct Parsed<T> {
    parse: T,
}

#[derive(Deserialize)]
struct SectionList {
    sections: Vec<Section>,
}

#[derive(Deserialize)]
struct Section {
    line: String,
    index: SectionIndex,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SectionIndex {
    Number(u32),
    Text(String),
}

pub(crate) fn sections(bytes: &[u8]) -> Result<Vec<(String, u32)>, String> {
    let response: Parsed<SectionList> =
        serde_json::from_slice(bytes).map_err(|_| "invalid section lookup response".to_owned())?;
    let mut result = Vec::new();
    for section in response.parse.sections {
        let index = match section.index {
            SectionIndex::Number(index) => index,
            // T-prefixed indices are transcluded template sections. As before,
            // only numeric indices belonging to the current page can be fetched.
            SectionIndex::Text(raw)
                if raw
                    .strip_prefix('T')
                    .is_some_and(|id| id.parse::<u32>().is_ok()) =>
            {
                continue;
            }
            SectionIndex::Text(raw) => raw
                .parse()
                .map_err(|_| "invalid section index".to_owned())?,
        };
        result.push((section.line.trim().to_owned(), index));
    }
    Ok(result)
}

#[derive(Deserialize)]
struct Rendered {
    text: Html,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Html {
    Text(String),
    Legacy {
        #[serde(rename = "*")]
        value: String,
    },
}

pub(crate) fn sanitized_html(bytes: &[u8]) -> Result<String, String> {
    let response: Parsed<Rendered> = serde_json::from_slice(bytes)
        .map_err(|_| "rendered section payload does not expose HTML text".to_owned())?;
    let html = match response.parse.text {
        Html::Text(value) | Html::Legacy { value } => value,
    };
    Ok(sp42_fetch::sanitize_rendered_html(&html))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_projections_require_arrays_and_a_positive_resolved_id() {
        let data = br#"{"query":{"pages":[{"title":"extra","revisions":[{"revid":42,"slots":{"main":{"content":""}}}]}]}}"#;
        assert_eq!(latest(data, "title").unwrap(), 42);
        assert_eq!(wikitext(data, "title").unwrap(), "");
        for data in [
            r#"{"query":{"pages":{"0":{"revisions":[{"revid":42}]}}}}"#,
            r#"{"query":{"pages":[{"revisions":{"0":{"revid":42}}}]}}"#,
            r#"{"query":{"pages":[{"revisions":[{"revid":0}]}]}}"#,
            r#"{"query":{"pages":[{"missing":true}]}}"#,
        ] {
            let ActionError::Execution { code, .. } = latest(data.as_bytes(), "title").unwrap_err();
            assert_eq!(code.as_deref(), Some("missing-revision"));
            let ActionError::Execution { code, .. } =
                wikitext(data.as_bytes(), "title").unwrap_err();
            assert_eq!(code.as_deref(), Some("missing-content"));
        }
        let ActionError::Execution { code, .. } = latest(b"{", "title").unwrap_err();
        assert!(code.is_none());
    }

    #[test]
    fn malformed_rows_are_not_an_empty_section_list() {
        let data = br#"{"parse":{"sections":[{"line":" A ","index":1},{"line":"B","index":"2"},{"line":"T","index":"T3"}]}}"#;
        assert_eq!(
            sections(data).unwrap(),
            [("A".to_owned(), 1), ("B".to_owned(), 2)]
        );
        for row in [
            r#"{"line":"A","index":"4294967296"}"#,
            r#"{"line":"A","index":-1}"#,
            r#"{"index":1}"#,
            "null",
        ] {
            let data = format!(r#"{{"parse":{{"sections":[{{"line":"B","index":2}},{row}]}}}}"#);
            assert!(sections(data.as_bytes()).is_err());
        }
    }

    #[test]
    fn both_rendered_formats_pass_through_the_sanitizer() {
        for data in [
            r#"{"parse":{"text":"<p onclick='bad()'>Good</p>"}}"#,
            r#"{"parse":{"text":{"*":"<p onclick='bad()'>Good</p>"}}}"#,
        ] {
            let html = sanitized_html(data.as_bytes()).unwrap();
            assert!(html.contains("Good") && !html.contains("onclick"));
        }
        assert!(sanitized_html(br#"{"parse":{"text":[]}}"#).is_err());
    }
}
