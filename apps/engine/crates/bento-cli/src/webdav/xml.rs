//! PROPFIND bodies and `207 Multi-Status` documents (RFC 4918 §9.1, §14).
//!
//! Every resource has the same small set of live properties; a `prop` request gets the ones it asked for in a
//! `200` propstat and the unknown ones in a `404` propstat. There are no dead properties (the server is read-only)
//! and no lock properties (the server is DAV class 1, so clients mount it read-only).

use chrono::{DateTime, Utc};

pub const DAV: &str = "DAV:";

/// One resource of a multistatus.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Already percent-encoded (`path::href`).
    pub href: String,
    pub name: String,
    pub collection: bool,
    pub size: Option<u64>,
    pub modified: Option<DateTime<Utc>>,
    pub created: Option<DateTime<Utc>>,
    pub content_type: Option<String>,
    /// With its quotes, e.g. `"abc-12"`.
    pub etag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropRequest {
    AllProp,
    PropName,
    /// `(namespace, local name)` pairs, in request order.
    Props(Vec<(String, String)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadRequest;

/// The properties of `body`; an empty body means `allprop` (RFC 4918 §9.1).
pub fn parse_propfind(body: &[u8]) -> Result<PropRequest, BadRequest> {
    let text = std::str::from_utf8(body).map_err(|_| BadRequest)?;
    if text.trim().is_empty() {
        return Ok(PropRequest::AllProp);
    }
    let document = roxmltree::Document::parse(text).map_err(|_| BadRequest)?;
    let root = document.root_element();
    if !is_dav(&root, "propfind") {
        return Err(BadRequest);
    }
    for child in root.children().filter(roxmltree::Node::is_element) {
        if is_dav(&child, "allprop") {
            return Ok(PropRequest::AllProp);
        }
        if is_dav(&child, "propname") {
            return Ok(PropRequest::PropName);
        }
        if is_dav(&child, "prop") {
            let props = child
                .children()
                .filter(roxmltree::Node::is_element)
                .map(|prop| {
                    let name = prop.tag_name();
                    (name.namespace().unwrap_or_default().to_owned(), name.name().to_owned())
                })
                .collect();
            return Ok(PropRequest::Props(props));
        }
    }
    Err(BadRequest)
}

fn is_dav(node: &roxmltree::Node<'_, '_>, name: &str) -> bool {
    node.tag_name().namespace() == Some(DAV) && node.tag_name().name() == name
}

/// RFC 1123 date, as `getlastmodified` and `Last-Modified` use.
pub fn http_date(moment: &DateTime<Utc>) -> String {
    moment.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// The live properties of `entry`: `(local name in DAV:, value as XML)`.
fn live_props(entry: &Entry) -> Vec<(&'static str, String)> {
    let mut props = vec![
        ("displayname", escape(&entry.name)),
        (
            "resourcetype",
            if entry.collection {
                "<D:collection/>".to_owned()
            } else {
                String::new()
            },
        ),
    ];
    if let Some(created) = &entry.created {
        props.push(("creationdate", created.format("%Y-%m-%dT%H:%M:%SZ").to_string()));
    }
    if let Some(modified) = &entry.modified {
        props.push(("getlastmodified", http_date(modified)));
    }
    if !entry.collection {
        if let Some(size) = entry.size {
            props.push(("getcontentlength", size.to_string()));
        }
        if let Some(content_type) = &entry.content_type {
            props.push(("getcontenttype", escape(content_type)));
        }
        if let Some(etag) = &entry.etag {
            props.push(("getetag", escape(etag)));
        }
    }
    props
}

/// The whole `207` body for `entries`.
pub fn multistatus(entries: &[Entry], request: &PropRequest) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">\n");
    for entry in entries {
        out.push_str("<D:response><D:href>");
        out.push_str(&escape(&entry.href));
        out.push_str("</D:href>");
        let props = live_props(entry);
        match request {
            PropRequest::AllProp => propstat(&mut out, &props, "200 OK", false),
            PropRequest::PropName => propstat(&mut out, &props, "200 OK", true),
            PropRequest::Props(asked) => {
                let mut found = Vec::new();
                let mut missing = Vec::new();
                for (namespace, local) in asked {
                    match props.iter().find(|(name, _)| namespace == DAV && name == local) {
                        Some(prop) => found.push(prop.clone()),
                        None => missing.push((namespace.as_str(), local.as_str())),
                    }
                }
                if !found.is_empty() || missing.is_empty() {
                    propstat(&mut out, &found, "200 OK", false);
                }
                if !missing.is_empty() {
                    out.push_str("<D:propstat><D:prop>");
                    for (index, (namespace, local)) in missing.iter().enumerate() {
                        if *namespace == DAV {
                            out.push_str(&format!("<D:{local}/>"));
                        } else if namespace.is_empty() {
                            out.push_str(&format!("<{local} xmlns=\"\"/>"));
                        } else {
                            out.push_str(&format!("<x{index}:{local} xmlns:x{index}=\"{}\"/>", escape(namespace)));
                        }
                    }
                    out.push_str("</D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat>");
                }
            }
        }
        out.push_str("</D:response>\n");
    }
    out.push_str("</D:multistatus>\n");
    out
}

fn propstat(out: &mut String, props: &[(&str, String)], status: &str, names_only: bool) {
    out.push_str("<D:propstat><D:prop>");
    for (name, value) in props {
        if names_only || value.is_empty() {
            out.push_str(&format!("<D:{name}/>"));
        } else {
            out.push_str(&format!("<D:{name}>{value}</D:{name}>"));
        }
    }
    out.push_str(&format!("</D:prop><D:status>HTTP/1.1 {status}</D:status></D:propstat>"));
}

/// `403` body of a `Depth: infinity` PROPFIND (RFC 4918 §9.1).
pub fn finite_depth_error() -> String {
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:error xmlns:D=\"DAV:\"><D:propfind-finite-depth/></D:error>\n"
        .to_owned()
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn file() -> Entry {
        Entry {
            href: "/Files/a%20%26%20b.txt".into(),
            name: "a & b.txt".into(),
            collection: false,
            size: Some(11),
            modified: Some(Utc.with_ymd_and_hms(2024, 5, 3, 14, 7, 9).unwrap()),
            created: Some(Utc.with_ymd_and_hms(2024, 5, 1, 8, 0, 0).unwrap()),
            content_type: Some("text/plain".into()),
            etag: Some("\"abc-11\"".into()),
        }
    }

    fn folder() -> Entry {
        Entry {
            href: "/Files/".into(),
            name: "Files".into(),
            collection: true,
            size: None,
            modified: None,
            created: None,
            content_type: None,
            etag: None,
        }
    }

    #[test]
    fn propfind_bodies() {
        assert_eq!(parse_propfind(b""), Ok(PropRequest::AllProp));
        assert_eq!(parse_propfind(b"  \n"), Ok(PropRequest::AllProp));
        assert_eq!(
            parse_propfind(br#"<?xml version="1.0"?><propfind xmlns="DAV:"><allprop/></propfind>"#),
            Ok(PropRequest::AllProp)
        );
        assert_eq!(
            parse_propfind(br#"<a:propfind xmlns:a="DAV:"><a:propname/></a:propfind>"#),
            Ok(PropRequest::PropName)
        );
        // What Windows Explorer sends.
        let windows = br#"<?xml version="1.0" encoding="utf-8" ?><D:propfind xmlns:D="DAV:"><D:prop
            xmlns:Z="urn:schemas-microsoft-com:"><D:getcontentlength/><Z:Win32FileAttributes/></D:prop></D:propfind>"#;
        assert_eq!(
            parse_propfind(windows),
            Ok(PropRequest::Props(vec![
                ("DAV:".into(), "getcontentlength".into()),
                ("urn:schemas-microsoft-com:".into(), "Win32FileAttributes".into()),
            ]))
        );
        for bad in [&b"<propfind"[..], b"<x xmlns=\"DAV:\"/>", b"<propfind/>", b"\xff\xfe"] {
            assert_eq!(parse_propfind(bad), Err(BadRequest), "{bad:?}");
        }
    }

    #[test]
    fn allprop_lists_live_properties() {
        let body = multistatus(&[folder(), file()], &PropRequest::AllProp);
        assert!(body.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>"));
        assert!(body.contains("<D:href>/Files/</D:href>"));
        assert!(body.contains("<D:resourcetype><D:collection/></D:resourcetype>"));
        assert!(body.contains("<D:href>/Files/a%20%26%20b.txt</D:href>"));
        assert!(body.contains("<D:displayname>a &amp; b.txt</D:displayname>"));
        assert!(body.contains("<D:getcontentlength>11</D:getcontentlength>"));
        assert!(body.contains("<D:getlastmodified>Fri, 03 May 2024 14:07:09 GMT</D:getlastmodified>"));
        assert!(body.contains("<D:creationdate>2024-05-01T08:00:00Z</D:creationdate>"));
        assert!(body.contains("<D:getcontenttype>text/plain</D:getcontenttype>"));
        assert!(body.contains("<D:getetag>&quot;abc-11&quot;</D:getetag>"));
        assert!(body.contains("<D:resourcetype/>"));
        // The folder has no length, type or etag.
        let folder_part = body.split("</D:response>").next().unwrap();
        assert!(!folder_part.contains("getcontentlength"));
        roxmltree::Document::parse(&body).expect("well-formed");
    }

    #[test]
    fn prop_requests_split_found_and_missing() {
        let asked = PropRequest::Props(vec![
            ("DAV:".into(), "getcontentlength".into()),
            ("DAV:".into(), "quota-available-bytes".into()),
            ("http://apple.com/ns".into(), "x-y".into()),
            ("".into(), "plain".into()),
        ]);
        let body = multistatus(&[file()], &asked);
        assert!(body.contains(
            "<D:propstat><D:prop><D:getcontentlength>11</D:getcontentlength></D:prop>\
             <D:status>HTTP/1.1 200 OK</D:status></D:propstat>"
        ));
        assert!(body.contains("<D:quota-available-bytes/>"));
        assert!(body.contains("xmlns:x1=\"http://apple.com/ns\""));
        assert!(body.contains("<plain xmlns=\"\"/>"));
        assert!(body.contains("HTTP/1.1 404 Not Found"));
        assert!(!body.contains("displayname"));
        roxmltree::Document::parse(&body).expect("well-formed");
        // A property a folder does not have is missing, not empty.
        let body = multistatus(
            &[folder()],
            &PropRequest::Props(vec![("DAV:".into(), "getetag".into())]),
        );
        assert!(!body.contains("200 OK"));
        assert!(body.contains("<D:getetag/></D:prop><D:status>HTTP/1.1 404 Not Found"));
    }

    #[test]
    fn propname_has_no_values() {
        let body = multistatus(&[file()], &PropRequest::PropName);
        assert!(body.contains("<D:getcontentlength/>"));
        assert!(!body.contains(">11<"));
        roxmltree::Document::parse(&body).expect("well-formed");
    }

    #[test]
    fn finite_depth_error_is_xml() {
        let document = finite_depth_error();
        assert!(document.contains("<D:propfind-finite-depth/>"));
        roxmltree::Document::parse(&document).expect("well-formed");
    }
}
