//! Link classification and validation (the CVE-2026-20841 bug class).
//!
//! Every destination goes through [`classify`] before anything is shown on
//! hover or launched. Only http, https and mailto (with only the fields
//! to, cc, bcc, subject, body and in-reply-to) may reach the system opener, and only as the exact canonical
//! string returned here. Relative links resolve to local .md/.markdown/.txt
//! files that LMTE opens itself. Everything else is refused.
//!
//! Classification order (design doc, "Links"):
//!
//! 0. On the raw destination: more than [`MAX_LINK_BYTES`] bytes, or any
//!    control character, whitespace, backslash, bidi control or invisible
//!    format character, is refused.
//! 1. `scheme:` (RFC 3986: a letter, then letters, digits, `+`, `-`, `.`)
//!    is absolute. Only http, https and mailto pass the allowlist. The URI is
//!    parsed with `glib::Uri` in strict mode (components kept percent-encoded
//!    and normalized), the scheme lowercased, the host converted with
//!    `glib::hostname_to_ascii`. URIs with userinfo, http(s) without a host,
//!    invalid hosts, mailto with parameters that name a local file (attach,
//!    insert, in any case and encoding) and mailto with any field outside
//!    [`MAILTO_FIELDS`] are refused. The canonical string is checked again
//!    (characters, length, mailto fields, and that GLib parses it back to
//!    itself), and that one string is the
//!    `External` uri: shown on hover and launched, byte for byte.
//! 2. `//…` (network-path reference) is refused.
//! 3. `#fragment` alone is an in-document anchor.
//! 4. Anything else is relative: a `?query` is refused, a `#fragment` is
//!    split off, the path is percent-decoded once and resolved against the
//!    document's folder with realpath. It must be a regular file ending in
//!    .md, .markdown or .txt (any case). No folder (unsaved document) means
//!    refused, and so is a path into an automounter's folder such as `/net`,
//!    where looking at `/net/HOST` contacts HOST.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use glib::{Uri, UriFlags};

/// Longest destination accepted, in bytes (raw input and canonical form).
pub const MAX_LINK_BYTES: usize = 2083;

/// Strict GLib parsing (no `PARSE_RELAXED`), components kept percent-encoded.
/// GLib still normalizes them: `%XX` of unreserved characters is decoded, hex
/// digits are uppercased, and non-ASCII or non-graphic bytes are encoded, so
/// the canonical string is printable ASCII.
const URI_FLAGS: UriFlags = UriFlags::ENCODED;

/// Extensions LMTE opens itself, compared case-insensitively.
const OPENABLE_EXTENSIONS: [&str; 3] = ["md", "markdown", "txt"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
    Mailto,
}

impl Scheme {
    /// The lowercase scheme name, without the colon.
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Http => "http",
            Scheme::Https => "https",
            Scheme::Mailto => "mailto",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefusalReason {
    /// Scheme not in the allowlist (file:, javascript:, custom handlers, `C:`…).
    /// Holds the scheme in lowercase.
    SchemeNotAllowed(String),
    /// `//host/…` network-path reference.
    NetworkPath,
    /// mailto with a parameter that names a local file: attach, attachment,
    /// insert (any case, any encoding).
    MailtoAttachment,
    /// Control characters, whitespace, backslashes, bidi controls or
    /// invisible format characters (raw, or after decoding a local path or
    /// fragment, or in the canonical result).
    ForbiddenCharacters,
    /// Longer than 2,083 bytes (raw, or once canonicalized).
    TooLong,
    /// glib::Uri strict parse or IDNA host conversion failed. Also used for
    /// userinfo (`user@` before the host), http(s) without a host, invalid
    /// hosts, a mailto with an authority, and bad percent-encoding.
    Malformed,
    /// Relative link with a `?query`.
    RelativeQuery,
    /// mailto with a field outside [`MAILTO_FIELDS`] (for example `from=`).
    MailtoField,
    /// Relative link from a document that has never been saved.
    NoDocumentFolder,
    /// Target missing, not a regular file, or not .md/.markdown/.txt.
    NotAnOpenableFile,
}

impl RefusalReason {
    /// Short, plain-text reason for the hover tooltip.
    pub fn describe(&self) -> String {
        match self {
            RefusalReason::SchemeNotAllowed(s) => {
                let shown = safe_display(s, 24);
                format!("Blocked: \"{shown}:\" links are not opened")
            }
            RefusalReason::NetworkPath => "Blocked: network path".into(),
            RefusalReason::MailtoAttachment => "Blocked: mail link with an attachment".into(),
            RefusalReason::MailtoField => "Blocked: mail link with an unsupported field".into(),
            RefusalReason::ForbiddenCharacters => {
                "Blocked: link contains hidden or unsafe characters".into()
            }
            RefusalReason::TooLong => "Blocked: link is too long".into(),
            RefusalReason::Malformed => "Blocked: malformed link".into(),
            RefusalReason::RelativeQuery => "Blocked: local link with a query".into(),
            RefusalReason::NoDocumentFolder => "Save the document to open local links".into(),
            RefusalReason::NotAnOpenableFile => {
                "Not an openable .md, .markdown or .txt file".into()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// Safe to pass to `gio::AppInfo::launch_default_for_uri`, byte for byte.
    /// `uri` is printable ASCII, at most [`MAX_LINK_BYTES`] bytes, has a
    /// lowercase scheme, no userinfo, and (http/https) an ASCII host.
    External { uri: String, scheme: Scheme },
    /// A canonicalized regular file LMTE opens in a new tab.
    /// `fragment` is percent-decoded once, without the `#`; `None` when the
    /// link has no fragment or an empty one.
    LocalFile {
        path: PathBuf,
        fragment: Option<String>,
    },
    /// `#fragment` inside the current document, percent-decoded once,
    /// without the `#` (empty for a bare `#`).
    Anchor { fragment: String },
    Refused {
        reason: RefusalReason,
        /// The destination as plain text, for "Copy link" and the tooltip.
        /// Identical to the input unless the input holds control characters,
        /// whitespace other than U+0020, bidi controls or invisible format
        /// characters: those are percent-encoded so they show. Cut after
        /// [`MAX_LINK_BYTES`] bytes with a trailing `…`.
        display: String,
    },
}

impl LinkTarget {
    /// True for every target except [`LinkTarget::Refused`], which offers
    /// only "Copy link".
    pub fn is_activatable(&self) -> bool {
        !matches!(self, LinkTarget::Refused { .. })
    }
}

/// Classifies a link destination (as reported by pulldown-cmark, after its
/// unescaping). `doc_dir` is the folder of the saved document, if any.
/// Order: scheme → absolute route; `//` → refused; `#…` → anchor; else relative.
///
/// Relative links touch the filesystem (realpath and stat); everything else
/// is pure computation.
pub fn classify(dest: &str, doc_dir: Option<&Path>) -> LinkTarget {
    match classify_inner(dest, doc_dir) {
        Ok(target) => target,
        Err(reason) => LinkTarget::Refused {
            reason,
            display: safe_display(dest, MAX_LINK_BYTES),
        },
    }
}

/// Plain text for the hover tooltip and the status bar. Set it as text
/// (`set_tooltip_text`), never as Pango markup: a valid URI may contain `<`
/// or `&`.
pub fn hover_text(target: &LinkTarget) -> String {
    match target {
        LinkTarget::External { uri, .. } => format!("Ctrl+click to open {uri}"),
        LinkTarget::LocalFile { path, .. } => format!("Ctrl+click to open {}", path.display()),
        LinkTarget::Anchor { fragment } => format!("Ctrl+click to go to #{fragment}"),
        LinkTarget::Refused { reason, .. } => reason.describe(),
    }
}

fn classify_inner(dest: &str, doc_dir: Option<&Path>) -> Result<LinkTarget, RefusalReason> {
    if dest.len() > MAX_LINK_BYTES {
        return Err(RefusalReason::TooLong);
    }
    if dest.chars().any(is_forbidden_raw) {
        return Err(RefusalReason::ForbiddenCharacters);
    }
    if let Some(scheme) = leading_scheme(dest) {
        return classify_absolute(dest, scheme);
    }
    if dest.starts_with("//") {
        return Err(RefusalReason::NetworkPath);
    }
    if let Some(fragment) = dest.strip_prefix('#') {
        return Ok(LinkTarget::Anchor {
            fragment: decode_component(fragment)?,
        });
    }
    classify_relative(dest, doc_dir, &automounts())
}

// ---------------------------------------------------------------------------
// Characters

/// Bidi controls: embeddings, overrides, isolates and the implicit marks.
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
    )
}

/// Characters that draw nothing (format characters, fillers, variation
/// selectors, tag characters) and can hide or smuggle text in a link.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{0600}'..='\u{0605}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200D}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// Refused anywhere in a raw destination and in a canonical URI.
fn is_forbidden_raw(c: char) -> bool {
    c.is_control() || c.is_whitespace() || c == '\\' || is_bidi_control(c) || is_invisible(c)
}

/// Refused in a decoded local path or fragment. An ordinary space is fine
/// there (`My%20File.md`); nothing else from the raw list is.
fn is_forbidden_decoded(c: char) -> bool {
    c != ' ' && is_forbidden_raw(c)
}

/// Plain-text form of untrusted text: hidden characters percent-encoded,
/// cut after `max_bytes` with an ellipsis.
fn safe_display(text: &str, max_bytes: usize) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len().min(max_bytes) + 4);
    for c in text.chars() {
        if out.len() >= max_bytes {
            out.push('…');
            break;
        }
        if c != ' ' && c != '\\' && is_forbidden_raw(c) {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Percent-encoding

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes every `%XX` once. `None` on a `%` without two hex digits or a
/// result that is not UTF-8.
fn percent_decode_strict(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_value(*bytes.get(i + 1)?)?;
            let lo = hex_value(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Decodes valid `%XX` sequences once and keeps anything else as is.
fn percent_decode_lenient(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).copied().and_then(hex_value),
                bytes.get(i + 2).copied().and_then(hex_value),
            )
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Percent-decodes a local path or fragment once and checks the result.
fn decode_component(s: &str) -> Result<String, RefusalReason> {
    let decoded = percent_decode_strict(s).ok_or(RefusalReason::Malformed)?;
    if decoded.chars().any(is_forbidden_decoded) {
        return Err(RefusalReason::ForbiddenCharacters);
    }
    Ok(decoded)
}

// ---------------------------------------------------------------------------
// Absolute URIs

/// The RFC 3986 scheme at the start of `dest`, as written (without `:`).
fn leading_scheme(dest: &str) -> Option<&str> {
    let colon = dest.find(':')?;
    let candidate = &dest[..colon];
    let mut bytes = candidate.bytes();
    let first = bytes.next()?;
    let valid = first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    valid.then_some(candidate)
}

fn classify_absolute(dest: &str, raw_scheme: &str) -> Result<LinkTarget, RefusalReason> {
    let name = raw_scheme.to_ascii_lowercase();
    let scheme = match name.as_str() {
        "http" => Scheme::Http,
        "https" => Scheme::Https,
        "mailto" => Scheme::Mailto,
        _ => return Err(RefusalReason::SchemeNotAllowed(name)),
    };
    if scheme == Scheme::Mailto && mailto_has_attachment(dest) {
        return Err(RefusalReason::MailtoAttachment);
    }
    if encoded_authority_has_hidden_chars(&dest[raw_scheme.len() + 1..]) {
        return Err(RefusalReason::ForbiddenCharacters);
    }
    let (canonical, host) = canonical_form(dest, scheme)?;
    validate_canonical(&canonical, scheme, host.as_deref())?;
    Ok(LinkTarget::External {
        uri: canonical,
        scheme,
    })
}

/// GLib percent-decodes the host, and its IDNA step silently drops invisible
/// characters (`ex%E2%80%8Bample.com` becomes `example.com`). Refuse hidden
/// characters behind percent-encoding in the authority, as in the raw text.
/// `after_scheme` is the destination after `scheme:`.
fn encoded_authority_has_hidden_chars(after_scheme: &str) -> bool {
    let Some(rest) = after_scheme.strip_prefix("//") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let decoded = percent_decode_lenient(authority.as_bytes());
    String::from_utf8_lossy(&decoded)
        .chars()
        .any(is_forbidden_raw)
}

/// Parses `input` strictly and rebuilds it with a lowercase scheme and an
/// ASCII host. Returns the canonical string and its host.
fn canonical_form(input: &str, scheme: Scheme) -> Result<(String, Option<String>), RefusalReason> {
    let uri = Uri::parse(input, URI_FLAGS).map_err(|_| RefusalReason::Malformed)?;
    if uri.scheme().as_str() != scheme.as_str() {
        return Err(RefusalReason::Malformed);
    }
    // `user@host` hides the real host behind a familiar name. Refuse any
    // userinfo, even an empty one (`https://@host`).
    if uri.userinfo().is_some()
        || uri.user().is_some()
        || uri.password().is_some()
        || uri.auth_params().is_some()
    {
        return Err(RefusalReason::Malformed);
    }
    let host = match (scheme, uri.host()) {
        (Scheme::Mailto, None) => None,
        (Scheme::Http | Scheme::Https, Some(h)) if !h.is_empty() => Some(canonical_host(&h)?),
        // mailto with an authority, or http(s) without a host.
        _ => return Err(RefusalReason::Malformed),
    };
    let path = uri.path();
    // g_uri_join's preconditions; parse output always meets them, but a
    // failed precondition would return NULL, so check rather than trust.
    let path_ok = match host {
        Some(_) => path.is_empty() || path.starts_with('/'),
        None => !path.starts_with("//"),
    };
    if !path_ok {
        return Err(RefusalReason::Malformed);
    }
    let query = uri.query();
    let fragment = uri.fragment();
    let joined = Uri::join(
        URI_FLAGS,
        Some(scheme.as_str()),
        None,
        host.as_deref(),
        uri.port(),
        &path,
        query.as_deref(),
        fragment.as_deref(),
    );
    Ok((joined.to_string(), host))
}

/// The host as GLib's canonical ASCII form, or an error if it is not a
/// plain DNS name or IP address.
fn canonical_host(raw: &str) -> Result<String, RefusalReason> {
    let ascii = glib::hostname_to_ascii(raw)
        .ok_or(RefusalReason::Malformed)?
        .to_string();
    if ascii.contains(':') {
        // IPv6 literal (GLib strips the brackets). Zone IDs are refused.
        let plain = ascii
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
        return if plain && glib::hostname_is_ip_address(&ascii) {
            Ok(ascii.to_ascii_lowercase())
        } else {
            Err(RefusalReason::Malformed)
        };
    }
    if glib::hostname_is_ip_address(&ascii) {
        // Dotted-quad IPv4, decimal, no leading zeros.
        return Ok(ascii);
    }
    validate_dns_name(&ascii)?;
    // Punycode can encode anything; refuse labels that decode to hidden
    // characters, and ACE labels that do not decode at all.
    let unicode = glib::hostname_to_unicode(&ascii).ok_or(RefusalReason::Malformed)?;
    if unicode.chars().any(is_forbidden_raw) {
        return Err(RefusalReason::ForbiddenCharacters);
    }
    Ok(ascii)
}

/// Letters, digits, `-` and `_` in labels of 1 to 63 bytes, at most 253 bytes
/// in all, one optional trailing dot. A last label that is a number would be
/// read as an IPv4 address by browsers (`2130706433`, `0x7f.1`, `1.2.3`), so
/// it is refused.
fn validate_dns_name(host: &str) -> Result<(), RefusalReason> {
    let name = host.strip_suffix('.').unwrap_or(host);
    if name.is_empty() || name.len() > 253 {
        return Err(RefusalReason::Malformed);
    }
    let mut last = "";
    for label in name.split('.') {
        let valid = !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if !valid {
            return Err(RefusalReason::Malformed);
        }
        last = label;
    }
    let numeric = last.bytes().all(|b| b.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()));
    if numeric {
        return Err(RefusalReason::Malformed);
    }
    Ok(())
}

/// Checks the canonical string itself: what is validated here is exactly
/// what is shown and launched.
fn validate_canonical(
    canonical: &str,
    scheme: Scheme,
    host: Option<&str>,
) -> Result<(), RefusalReason> {
    if canonical.len() > MAX_LINK_BYTES {
        return Err(RefusalReason::TooLong);
    }
    if !canonical.bytes().all(|b| b.is_ascii_graphic()) || canonical.chars().any(is_forbidden_raw) {
        return Err(RefusalReason::ForbiddenCharacters);
    }
    // GLib must read the canonical string back as the same URI.
    let (again, again_host) = canonical_form(canonical, scheme)?;
    if again != canonical || again_host.as_deref() != host {
        return Err(RefusalReason::Malformed);
    }
    if scheme == Scheme::Mailto && mailto_has_attachment(canonical) {
        return Err(RefusalReason::MailtoAttachment);
    }
    if scheme == Scheme::Mailto && mailto_has_unlisted_field(canonical) {
        return Err(RefusalReason::MailtoField);
    }
    Ok(())
}

/// The mailto header fields (RFC 6068 `hfields`) a link may carry, compared
/// after percent-decoding and in lowercase. Every other field is refused:
/// mail clients act on fields such as Claws Mail's `insert=<file>` (reads a
/// local file into the body) or `from=` without showing them.
pub const MAILTO_FIELDS: [&str; 6] = ["to", "cc", "bcc", "subject", "body", "in-reply-to"];

/// Percent-decodes `bytes` as many times as decoding changes anything.
fn decode_fully(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    loop {
        // Each change shortens the text by two bytes, so this terminates.
        let next = percent_decode_lenient(&bytes);
        if next == bytes {
            return bytes;
        }
        bytes = next;
    }
}

/// True if a field of the mailto `uri` is not one of [`MAILTO_FIELDS`]: its
/// name (before `=`, or the whole field when there is none), decoded fully
/// and lowercased, must equal one of them. Fields are split at `&` in
/// everything after the first `?`, the fragment included, because mail
/// clients do not stop at `#`. Empty fields (`&&`) are ignored.
fn mailto_has_unlisted_field(uri: &str) -> bool {
    let Some((_, fields)) = uri.split_once('?') else {
        return false;
    };
    fields.split('&').filter(|f| !f.is_empty()).any(|field| {
        let name = field.split('=').next().unwrap_or_default();
        let name = String::from_utf8_lossy(&decode_fully(name.as_bytes())).to_ascii_lowercase();
        !MAILTO_FIELDS.contains(&name.as_str())
    })
}

/// True if any mailto parameter name mentions a local file: "attach"
/// (attach, attachment, x-attach…) or "insert" (Claws Mail reads the file
/// named by `insert=` into the body), after decoding as many times as
/// decoding changes anything, in any case, ignoring punctuation and hidden
/// bytes inside the name. `?`, `&` and `;` all count as separators, so a `?`
/// or `&` encoded as `%3F` or `%26` does not hide a parameter from a client
/// that decodes before it splits.
fn mailto_has_attachment(uri: &str) -> bool {
    let bytes = decode_fully(uri.as_bytes());
    let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
    text.split(['?', '&', ';']).skip(1).any(|param| {
        let name = param.split('=').next().unwrap_or_default();
        let letters: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
        letters.contains("attach") || letters.contains("insert")
    })
}

// ---------------------------------------------------------------------------
// Relative references

fn classify_relative(
    dest: &str,
    doc_dir: Option<&Path>,
    automounts: &[PathBuf],
) -> Result<LinkTarget, RefusalReason> {
    let (path_part, fragment) = match dest.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment)),
        None => (dest, None),
    };
    if path_part.contains('?') {
        return Err(RefusalReason::RelativeQuery);
    }
    let decoded = decode_component(path_part)?;
    let fragment = match fragment {
        Some(f) if !f.is_empty() => Some(decode_component(f)?),
        _ => None,
    };
    let dir = doc_dir.ok_or(RefusalReason::NoDocumentFolder)?;
    // Before anything looks at the path: that alone can make a mount.
    if !automounts.is_empty() && reaches_automount(dir, &decoded, automounts) {
        return Err(RefusalReason::NetworkPath);
    }
    let canonical =
        std::fs::canonicalize(dir.join(&decoded)).map_err(|_| RefusalReason::NotAnOpenableFile)?;
    let is_file = std::fs::metadata(&canonical).is_ok_and(|m| m.is_file());
    if !is_file || !has_openable_extension(&canonical) {
        return Err(RefusalReason::NotAnOpenableFile);
    }
    // The canonical path is what the tooltip shows; a symlink must not bring
    // hidden characters (or bytes that do not display) back in.
    match canonical.to_str() {
        Some(s) if !s.chars().any(is_forbidden_decoded) => {}
        _ => return Err(RefusalReason::ForbiddenCharacters),
    }
    Ok(LinkTarget::LocalFile {
        path: canonical,
        fragment,
    })
}

/// Folders whose entries are mounted when something looks at them, under names
/// that can say which host to ask: indirect automounter maps (`/net -hosts`)
/// and AFS. Read at most every two seconds: a document's links are checked
/// one by one.
fn automounts() -> Arc<[PathBuf]> {
    const KEEP: Duration = Duration::from_secs(2);
    static SEEN: Mutex<Option<(Instant, Arc<[PathBuf]>)>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, found)) = &*seen
        && at.elapsed() < KEEP
    {
        return found.clone();
    }
    let info = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
    let found: Arc<[PathBuf]> = automounts_in(&info).into();
    *seen = Some((Instant::now(), found.clone()));
    found
}

fn automounts_in(mountinfo: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut out = Vec::new();
    for line in mountinfo.split(|&b| b == b'\n') {
        let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
        let (Some(point), Some(dash)) = (fields.get(4), fields.iter().position(|f| *f == b"-"))
        else {
            continue;
        };
        // A direct map mounts one fixed thing; the kernel says which it is.
        let options = fields.get(dash + 3).copied().unwrap_or_default();
        let by_name = match fields.get(dash + 1) {
            Some(&b"autofs") => options.split(|&b| b == b',').any(|o| o == b"indirect"),
            Some(&b"afs") => *point == b"/afs",
            _ => false,
        };
        if by_name {
            out.push(std::ffi::OsString::from_vec(unescape_octal(point)).into());
        }
    }
    out
}

/// mountinfo writes space, tab, newline and backslash as `\ooo`.
fn unescape_octal(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if let [b'\\', a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', ..] = s[i..] {
            out.push((a - b'0') << 6 | (b - b'0') << 3 | (c - b'0'));
            i += 4;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

/// Whether resolving `path` from the document's folder `dir` would look at an
/// entry of one of `automounts`, other than the entry the document itself is
/// in. Follows the path one component at a time, links included, and looks at
/// nothing beyond the entry that decides it.
fn reaches_automount(dir: &Path, path: &str, automounts: &[PathBuf]) -> bool {
    // The document was read from there, so this contacts nothing new.
    let home = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let entry = |p: &Path| {
        automounts.iter().find_map(|m| {
            let name = p.strip_prefix(m).ok()?.components().next()?;
            Some(m.join(name))
        })
    };
    let own = entry(&home);
    let push = |todo: &mut Vec<PathBuf>, p: &Path| {
        todo.extend(p.components().rev().map(|c| PathBuf::from(c.as_os_str())));
    };
    let mut todo = Vec::new();
    push(&mut todo, Path::new(path));
    let mut at = home;
    let mut links = 0;
    while let Some(step) = todo.pop() {
        match step.components().next() {
            Some(Component::ParentDir) => {
                at.pop();
                continue;
            }
            Some(Component::RootDir) => {
                at = PathBuf::from("/");
                continue;
            }
            Some(Component::Normal(_)) => at.push(&step),
            _ => continue,
        }
        let reached = entry(&at);
        if reached.is_some() && reached != own {
            return true;
        }
        if let Ok(to) = std::fs::read_link(&at) {
            links += 1;
            if links > 40 {
                // realpath gives up here too.
                return false;
            }
            at.pop();
            push(&mut todo, &to);
        }
    }
    false
}

fn has_openable_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        OPENABLE_EXTENSIONS
            .iter()
            .any(|a| e.eq_ignore_ascii_case(a))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_scheme_follows_rfc3986() {
        assert_eq!(leading_scheme("https://x"), Some("https"));
        assert_eq!(leading_scheme("HtTpS://x"), Some("HtTpS"));
        assert_eq!(leading_scheme("C:/x.md"), Some("C"));
        assert_eq!(leading_scheme("x:y.md"), Some("x"));
        assert_eq!(leading_scheme("vnd.ms-excel:x"), Some("vnd.ms-excel"));
        assert_eq!(leading_scheme("a+b-c.d:x"), Some("a+b-c.d"));
        assert_eq!(leading_scheme(":x"), None);
        assert_eq!(leading_scheme("1http://x"), None);
        assert_eq!(leading_scheme("./x:y.md"), None);
        assert_eq!(leading_scheme("a/b:c"), None);
        assert_eq!(leading_scheme("java%73cript:alert(1)"), None);
        assert_eq!(leading_scheme("x.md"), None);
        assert_eq!(leading_scheme("_x:y"), None);
    }

    #[test]
    fn strict_decoder_rejects_bad_escapes_and_non_utf8() {
        assert_eq!(
            percent_decode_strict("My%20File.md").as_deref(),
            Some("My File.md")
        );
        assert_eq!(percent_decode_strict("%c3%bc").as_deref(), Some("ü"));
        assert_eq!(percent_decode_strict("%2541").as_deref(), Some("%41"));
        assert_eq!(percent_decode_strict(""), Some(String::new()));
        assert_eq!(percent_decode_strict("%"), None);
        assert_eq!(percent_decode_strict("a%4"), None);
        assert_eq!(percent_decode_strict("a%zz"), None);
        assert_eq!(percent_decode_strict("%FF"), None);
        assert_eq!(percent_decode_strict("%C3"), None);
    }

    #[test]
    fn lenient_decoder_keeps_bad_escapes() {
        assert_eq!(percent_decode_lenient(b"%41%zz%4"), b"A%zz%4".to_vec());
        assert_eq!(percent_decode_lenient(b"%2561"), b"%61".to_vec());
        assert_eq!(percent_decode_lenient(b"%"), b"%".to_vec());
    }

    #[test]
    fn character_classes() {
        for c in ['\0', '\n', '\r', '\t', '\u{7F}', '\u{85}', '\u{9F}'] {
            assert!(is_forbidden_raw(c), "{c:?}");
            assert!(is_forbidden_decoded(c), "{c:?}");
        }
        for c in [
            ' ', '\u{A0}', '\u{2028}', '\u{2029}', '\u{3000}', '\u{1680}',
        ] {
            assert!(is_forbidden_raw(c), "{c:?}");
        }
        assert!(!is_forbidden_decoded(' '));
        assert!(is_forbidden_decoded('\u{A0}'));
        for c in [
            '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
        ] {
            assert!(is_bidi_control(c), "{c:?}");
            assert!(is_forbidden_raw(c), "{c:?}");
            assert!(is_forbidden_decoded(c), "{c:?}");
        }
        for c in [
            '\u{200B}',
            '\u{FEFF}',
            '\u{00AD}',
            '\u{E0041}',
            '\u{FE0F}',
            '\u{2060}',
        ] {
            assert!(is_invisible(c), "{c:?}");
            assert!(is_forbidden_raw(c), "{c:?}");
        }
        assert!(is_forbidden_raw('\\'));
        assert!(is_forbidden_decoded('\\'));
        for c in ['a', 'ü', 'Z', '%', '/', ':', '@', '#', '?', '漢', '😀'] {
            assert!(!is_forbidden_raw(c), "{c:?}");
            assert!(!is_forbidden_decoded(c), "{c:?}");
        }
    }

    #[test]
    fn automounts_that_name_hosts_are_found() {
        let info = b"\
22 28 0:21 / /proc rw,nosuid shared:12 - proc proc rw\n\
40 28 0:35 / /proc/sys/fs/binfmt_misc rw shared:13 - autofs systemd-1 rw,fd=44,timeout=0,direct,pipe_ino=1\n\
50 28 0:40 / /net rw,relatime shared:20 - autofs -hosts rw,fd=7,timeout=300,indirect,pipe_ino=2\n\
51 28 0:41 / /my\\040maps rw - autofs /etc/auto.x rw,fd=8,indirect\n\
52 28 0:42 / /afs rw - afs none rw,dyn\n\
53 28 0:43 / /mnt/vol rw - afs #cell:vol rw\n\
54 28 8:1 / / rw - ext4 /dev/sda1 rw\n";
        let found = automounts_in(info);
        assert_eq!(found, ["/net", "/my maps", "/afs"].map(PathBuf::from));
        assert!(automounts_in(b"\n1 2\n - \n").is_empty());
    }

    #[test]
    fn links_into_an_automounters_folder_are_refused() {
        let root = std::env::temp_dir().join(format!("lmte-links-auto-{}", std::process::id()));
        std::fs::create_dir_all(root.join("docs")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        for f in [
            "docs/a.md",
            "net/evil/a.md",
            "net/ours/a.md",
            "net/ours/b.md",
        ] {
            std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
            std::fs::write(root.join(f), "x").unwrap();
        }
        let docs = root.join("docs");
        std::os::unix::fs::symlink("../net/evil", docs.join("link")).unwrap();
        std::os::unix::fs::symlink("loop", docs.join("loop")).unwrap();
        let net = [root.join("net")];
        let refused = |dest: &str, dir: &Path, auto: &[PathBuf]| {
            classify_relative(dest, Some(dir), auto) == Err(RefusalReason::NetworkPath)
        };
        let absolute = format!("{}/net/evil/a.md", root.display());
        for dest in [
            absolute.as_str(),
            "../net/evil/a.md",
            "../net/evil/missing.md",
            // Walking through it is enough to contact the host.
            "../net/evil/../../docs/a.md",
            "%2E%2E/net/%65vil/a.md",
            "link/a.md",
        ] {
            assert!(refused(dest, &docs, &net), "{dest}");
            assert!(!refused(dest, &docs, &[]), "{dest}");
        }
        for dest in ["a.md", "../docs/a.md", "../net", "loop/x.md", "gone/x.md"] {
            assert!(!refused(dest, &docs, &net), "{dest}");
        }
        // A document that lives there reaches its own host, no other.
        let ours = root.join("net/ours");
        assert!(classify_relative("b.md", Some(&ours), &net).is_ok());
        assert!(refused("../evil/a.md", &ours, &net));
        // The document's folder is gone, but an absolute path does not need it.
        assert!(refused(&absolute, &root.join("gone"), &net));
    }

    #[test]
    fn dns_name_rules() {
        assert!(validate_dns_name("example.com").is_ok());
        assert!(validate_dns_name("example.com.").is_ok());
        assert!(validate_dns_name("localhost").is_ok());
        assert!(validate_dns_name("_dmarc.example.com").is_ok());
        assert!(validate_dns_name("xn--bcher-kva.example").is_ok());
        assert!(validate_dns_name(&"a".repeat(63)).is_ok());
        assert!(validate_dns_name(&"a".repeat(64)).is_err());
        assert!(validate_dns_name("").is_err());
        assert!(validate_dns_name(".").is_err());
        assert!(validate_dns_name("a..b").is_err());
        assert!(validate_dns_name(".a").is_err());
        assert!(validate_dns_name("a b").is_err());
        assert!(validate_dns_name("a@b").is_err());
        assert!(validate_dns_name("a/b").is_err());
        assert!(validate_dns_name("Example.com").is_err());
        assert!(validate_dns_name("2130706433").is_err());
        assert!(validate_dns_name("0x7f.0.0.1").is_err());
        assert!(validate_dns_name("1.2.3").is_err());
        assert!(validate_dns_name("example.0x1f").is_err());
        assert!(validate_dns_name("example.0x").is_err());
        assert!(validate_dns_name("1.2.3.4.").is_err());
        assert!(validate_dns_name("0xg.example").is_ok());
        let long = vec!["a".repeat(63); 4].join(".");
        assert_eq!(long.len(), 255);
        assert!(validate_dns_name(&long).is_err());
    }

    #[test]
    fn attachment_detection() {
        for s in [
            "mailto:a@b.c?attach=/etc/passwd",
            "mailto:a@b.c?ATTACHMENT=/etc/passwd",
            "mailto:?attach=x",
            "mailto:a@b.c?subject=x&Attach=y",
            "mailto:a@b.c?subject=x;attach=y",
            "mailto:a@b.c?%61ttach=y",
            "mailto:a@b.c?att%2561ch=y",
            "mailto:a@b.c?%252561ttach=y",
            "mailto:a@b.c%3Fattach=y",
            "mailto:a@b.c?x-attach=y",
            "mailto:a@b.c?att%00ach=y",
            "mailto:a@b.c?attach",
            "mailto:a@b.c?body=%26attach%3Dx",
            "mailto:a@b.c?insert=/etc/passwd",
            "mailto:a@b.c?INSERT=x",
            "mailto:a@b.c?%69nsert=x",
            "mailto:a@b.c?body=%26insert%3Dx",
        ] {
            assert!(mailto_has_attachment(s), "{s}");
        }
        for s in [
            "mailto:attach@example.com",
            "mailto:a@b.c?subject=attachments",
            "mailto:a@b.c?body=see%20attached",
            "mailto:a@b.c?body=insert%20coin",
            "mailto:insert@example.com",
            "mailto:a@b.c",
            "mailto:",
        ] {
            assert!(!mailto_has_attachment(s), "{s}");
        }
    }

    #[test]
    fn unlisted_mailto_fields() {
        for s in [
            "mailto:a@b.c?from=x",
            "mailto:a@b.c?subject=x&insert=y",
            "mailto:a@b.c?subject=x#&insert=y",
            "mailto:a@b.c?=x",
            "mailto:a@b.c?subject%3Dx",
            "mailto:a@b.c?%2573ubject=x&reply-to=y",
            "mailto:a@b.c?to%20=x",
        ] {
            assert!(mailto_has_unlisted_field(s), "{s}");
        }
        for s in [
            "mailto:a@b.c",
            "mailto:",
            "mailto:?",
            "mailto:a@b.c?subject=x&&body=a=b",
            "mailto:a@b.c?subject",
            "mailto:a@b.c?SUBJECT=x&In-Reply-To=%3Cx@y%3E",
            "mailto:a@b.c?%2573ubject=x",
            "mailto:a@b.c%3Ffrom=x",
            "mailto:a@b.c?body=x%26from%3Dy",
        ] {
            assert!(!mailto_has_unlisted_field(s), "{s}");
        }
    }

    #[test]
    fn safe_display_encodes_hidden_and_truncates() {
        assert_eq!(safe_display("x.md?q=1", 100), "x.md?q=1");
        assert_eq!(safe_display("a b\\c", 100), "a b\\c");
        assert_eq!(safe_display("a\u{202E}b\nc", 100), "a%E2%80%AEb%0Ac");
        assert_eq!(safe_display("abcdef", 3), "abc…");
        assert_eq!(safe_display("abc", 3), "abc");
        assert_eq!(safe_display("ééé", 3), "éé…");
    }
}
