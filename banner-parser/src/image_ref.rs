//! A hand-written parser for Docker image references.
//!
//! Replaces the former `image_ref.pest` grammar with a small recursive
//! matcher over the reference grammar from the Docker distribution spec:
//!
//! ```text
//! reference       := name [ ":" tag ] [ "@" digest ]
//! name            := [domain "/"] path-component ["/" path-component]*
//! domain          := domain-component ["." domain-component]* [":" port-number]
//! domain-component:= /[a-zA-Z0-9]|[a-zA-Z0-9][a-zA-Z0-9-]*[a-zA-Z0-9]/
//! path-component  := alpha-numeric [separator alpha-numeric]*
//! tag             := /[\w][\w.-]{0,127}/
//! digest          := digest-algorithm ":" digest-hex
//! ```

use std::error::Error;

use tracing::trace;

/// A parsed Docker image reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub r#ref: String,
    pub tag: Option<String>,
    pub digest: Option<String>,
}

/// Parse a Docker image reference into an [`ImageRef`].
///
/// # Errors
///
/// Returns an error if the input is not a valid image reference.
pub fn parse_docker_image_ref(input: &str) -> Result<ImageRef, Box<dyn Error + Send + Sync>> {
    let (name, rest) = parse_name(input)?;

    let mut tag = None;
    let mut digest = None;
    let mut rest = rest;

    // [ ":" tag ] [ "@" digest ] — check digest first because a digest
    // introduces an `@`, and tags never contain `@`.
    if let Some(after_at) = rest.strip_prefix('@') {
        let (digest_str, after_digest) = parse_digest(after_at)?;
        if !after_digest.is_empty() {
            return Err(format!("trailing input after digest: {after_digest}").into());
        }
        digest = Some(digest_str.to_string());
        rest = "";
    } else if let Some(after_colon) = rest.strip_prefix(':') {
        let (tag_str, after_tag) = parse_tag(after_colon)?;
        if !after_tag.is_empty() {
            return Err(format!("trailing input after tag: {after_tag}").into());
        }
        tag = Some(tag_str.to_string());
        rest = "";
    }

    if !rest.is_empty() {
        return Err(format!("unexpected trailing input: {rest}").into());
    }

    Ok(ImageRef {
        r#ref: name.to_string(),
        tag,
        digest,
    })
}

/// Parse the leading `name` component. Returns the name and the remainder.
fn parse_name(input: &str) -> Result<(&str, &str), Box<dyn Error + Send + Sync>> {
    if input.is_empty() {
        return Err("empty image reference".into());
    }

    // Try to split off an optional domain: a domain is only present if the
    // first `/`-separated component contains a `.` or `:` (per the Docker
    // spec, a component with neither is a path component, not a domain).
    let first_slash = input.find('/');
    let (after_domain, domain_len) = match first_slash {
        Some(idx) => {
            let candidate = &input[..idx];
            if candidate.contains('.') || candidate.contains(':') {
                if !is_valid_domain(candidate) {
                    return Err(format!("invalid domain: {candidate}").into());
                }
                // Consume the domain AND its trailing `/`.
                (&input[idx + 1..], idx + 1)
            } else {
                (input, 0)
            }
        }
        None => (input, 0),
    };

    // path components: alpha-numeric [separator alpha-numeric]* separated by /
    let mut consumed = domain_len;
    let mut remaining = after_domain;
    loop {
        let component = parse_path_component(remaining);
        if component.0.is_empty() {
            return Err(format!("invalid image name: {}", first_chars(input)).into());
        }
        consumed += component.0.len();
        remaining = component.1;
        if let Some(after_slash) = remaining.strip_prefix('/') {
            consumed += 1;
            remaining = after_slash;
            continue;
        }
        break;
    }

    Ok((&input[..consumed], remaining))
}

/// Parse one path component. Returns the consumed component and the rest.
fn parse_path_component(input: &str) -> (&str, &str) {
    let bytes = input.as_bytes();
    let mut idx = 0usize;

    // alpha-numeric+
    let start = idx;
    while idx < bytes.len() && (bytes[idx].is_ascii_digit() || bytes[idx].is_ascii_lowercase()) {
        idx += 1;
    }
    if idx == start {
        return ("", input);
    }

    // (separator alpha-numeric)*
    loop {
        let sep_start = idx;
        while idx < bytes.len() && matches!(bytes[idx], b'_' | b'.' | b'-') {
            idx += 1;
        }
        if idx == sep_start {
            break;
        }
        let alpha_start = idx;
        while idx < bytes.len() && (bytes[idx].is_ascii_digit() || bytes[idx].is_ascii_lowercase())
        {
            idx += 1;
        }
        if idx == alpha_start {
            // separators without a following alpha-numeric are invalid
            idx = sep_start;
            break;
        }
    }

    (&input[..idx], &input[idx..])
}

/// Is the candidate a valid domain (domain components + optional port)?
fn is_valid_domain(candidate: &str) -> bool {
    let (domain, port) = match candidate.rsplit_once(':') {
        Some((domain, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            (domain, true)
        }
        None => (candidate, false),
    };
    let _ = port;

    if domain.is_empty() {
        return false;
    }

    for component in domain.split('.') {
        if !is_valid_domain_component(component) {
            return false;
        }
    }
    true
}

fn is_valid_domain_component(component: &str) -> bool {
    let bytes = component.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if bytes.len() == 1 {
        return bytes[0].is_ascii_alphanumeric();
    }
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..bytes.len() - 1]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

/// Parse a tag. Returns the tag and the remainder.
fn parse_tag(input: &str) -> Result<(&str, &str), Box<dyn Error + Send + Sync>> {
    let bytes = input.as_bytes();
    let mut idx = 0usize;
    if idx >= bytes.len() || !is_tag_start(bytes[idx]) {
        return Err(format!("invalid tag: {}", first_chars(input)).into());
    }
    idx += 1;
    while idx < bytes.len() && is_tag_char(bytes[idx]) {
        idx += 1;
    }
    if idx - 1 > 128 {
        return Err("tag too long (max 128 characters)".into());
    }
    Ok((&input[..idx], &input[idx..]))
}

fn is_tag_start(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_tag_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-'
}

/// Parse a digest (`algorithm ":" hex`). Returns the digest and the remainder.
fn parse_digest(input: &str) -> Result<(&str, &str), Box<dyn Error + Send + Sync>> {
    // digest-algorithm
    let mut idx = 0usize;
    let bytes = input.as_bytes();

    // digest-algorithm-component
    if idx >= bytes.len() || !bytes[idx].is_ascii_alphabetic() {
        return Err("invalid digest algorithm".into());
    }
    idx += 1;
    while idx < bytes.len() && bytes[idx].is_ascii_alphanumeric() {
        idx += 1;
    }
    // (separator component)*
    loop {
        let sep_start = idx;
        while idx < bytes.len() && matches!(bytes[idx], b'+' | b'.' | b'-' | b'_') {
            idx += 1;
        }
        if idx == sep_start {
            break;
        }
        if idx >= bytes.len() || !bytes[idx].is_ascii_alphabetic() {
            idx = sep_start;
            break;
        }
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_alphanumeric() {
            idx += 1;
        }
    }

    if bytes.get(idx) != Some(&b':') {
        return Err("digest missing `:` separator".into());
    }
    idx += 1;

    // digest-hex: at least 32 hex digits
    let hex_start = idx;
    while idx < bytes.len() && bytes[idx].is_ascii_hexdigit() {
        idx += 1;
    }
    if idx - hex_start < 32 {
        return Err("digest hex too short (minimum 32 hex digits)".into());
    }

    Ok((&input[..idx], &input[idx..]))
}

/// The first few characters of a string, for error messages.
fn first_chars(input: &str) -> String {
    input.chars().take(16).collect()
}

/// Parses a docker URI.
///
/// # Errors
///
/// This function will return an error if the input cannot be parsed.
pub fn parse_docker_uri(input: &str) -> Result<(), Box<dyn Error + Send + Sync>> {
    trace!("docker ref = {input:?}");
    let parsed = parse_docker_image_ref(input)?;
    trace!("image_ref: {parsed:?}");
    Ok(())
}

#[cfg(test)]
mod docker_uri_parser_tests {
    use super::*;

    fn check(input: &str) {
        if let Err(e) = parse_docker_uri(input) {
            panic!("Failed to parse `{input}`: {e}");
        }
    }

    fn check_invalid(input: &str) {
        if let Ok(()) = parse_docker_uri(input) {
            panic!("this should be invalid: {input}");
        }
    }

    #[test]
    fn test_docker_images() {
        let ref_string = "localhost/test";
        check(ref_string);

        let ref_string = "localhost/test:latest";
        check(ref_string);

        let ref_string = "localhost:80/test:latest";
        check(ref_string);

        let ref_string = "registry-test.eu-west-1.elb.amazonaws.com/rustl3rs/test";
        check(ref_string);

        let ref_string = "registry-test.eu-west-1.elb.amazonaws.com/rustl3rs/test:latest";
        check(ref_string);

        let ref_string = "registry-test.eu-west-1.elb.amazonaws.com:5000/rustl3rs/test:latest";
        check(ref_string);

        let ref_string = "rust:latest";
        check(ref_string);

        let ref_string = "rust";
        check(ref_string);

        let ref_string = "local'host/test:latest";
        check_invalid(ref_string);
    }

    #[test]
    fn test_image_ref_fields() {
        let parsed = parse_docker_image_ref("rust:latest").expect("valid");
        assert_eq!(parsed.r#ref, "rust");
        assert_eq!(parsed.tag.as_deref(), Some("latest"));
        assert_eq!(parsed.digest, None);

        let parsed = parse_docker_image_ref("rust").expect("valid");
        assert_eq!(parsed.r#ref, "rust");
        assert_eq!(parsed.tag, None);

        let parsed =
            parse_docker_image_ref("rust@sha256:0000000000000000000000000000000000000000000000000000000000000000")
                .expect("valid");
        assert_eq!(parsed.r#ref, "rust");
        assert_eq!(parsed.tag, None);
        assert!(parsed.digest.is_some());
    }
}