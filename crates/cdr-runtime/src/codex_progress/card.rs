//! Bounded, redacted live progress card shared by Codex progress delivery.
use std::{
    collections::{HashMap, VecDeque},
    fmt::Write,
    time::{Duration, Instant},
};

const THOUGHT_TAIL: usize = 240;
const SHOWN_TOOLS: usize = 6;
const MAX_ACTIVE_TOOLS: usize = 24;
const MAX_COMPLETED_TOOLS: usize = 12;
const MAX_STORED_TOOL_ID: usize = 64;
const MAX_STORED_TOOL_NAME: usize = 48;
const MAX_STORED_TOOL_TITLE: usize = 128;
const MAX_CARD: usize = 1800;

fn is_sensitive_key_name(key: &str) -> bool {
    let lower = key
        .trim_matches(|c: char| matches!(c, '-' | '"' | '\'' | ' ' | '\t'))
        .to_ascii_lowercase();
    if matches!(
        lower.replace('-', "_").as_str(),
        "max_tokens"
            | "input_tokens"
            | "output_tokens"
            | "thought_tokens"
            | "thinking_tokens"
            | "total_tokens"
            | "prompt_tokens"
            | "completion_tokens"
            | "cache_tokens"
            | "cached_tokens"
            | "context_tokens"
            | "reasoning_tokens"
            | "num_tokens"
            | "token_limit"
            | "token_count"
            | "tokens_used"
            | "tokens_per_second"
    ) {
        return false;
    }
    [
        "token",
        "secret",
        "password",
        "passwd",
        "pwd",
        "apikey",
        "api_key",
        "api-key",
        "access_key",
        "access-key",
        "private_key",
        "private-key",
        "client_secret",
        "client-secret",
        "cookie",
        "set-cookie",
        "credential",
        "session_id",
        "session-id",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        || matches!(
            lower.as_str(),
            "auth"
                | "authorization"
                | "proxy-authorization"
                | "x-api-key"
                | "x-auth-token"
                | "bearer"
                | "sig"
                | "signature"
        )
}

fn is_cookie_header(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "cookie" | "set-cookie")
}

fn is_authorization_header(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "authorization" | "proxy-authorization")
}

fn is_auth_scheme(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "bearer"
            | "basic"
            | "token"
            | "bot"
            | "digest"
            | "apikey"
            | "api-key"
            | "oauth"
            | "mac"
            | "negotiate"
            | "ntlm"
            | "aws4-hmac-sha256"
    )
}

/// CLI flags that unconditionally take a secret value as the next argument.
/// Context-dependent short flags (`-p`, `-u`, `-a`) are handled by command context (H5, R3-L2).
fn is_sensitive_flag(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "--token"
            | "--api-key"
            | "--apikey"
            | "--password"
            | "--passwd"
            | "--secret"
            | "--auth"
            | "--access-token"
            | "--client-secret"
    )
}

fn normalized_command_name(token: &str) -> String {
    let base = token
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(token)
        .trim_matches(['"', '\'']);
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base)
        .to_ascii_lowercase()
}

fn is_pure_shell_operator(token: &str) -> bool {
    matches!(token, "|" | "||" | ";" | "&&" | "&" | "(")
}

fn split_trailing_shell_ops(token: &str) -> (&str, &str) {
    let core = token.trim_end_matches([';', '|']);
    let trail = &token[core.len()..];
    (core, trail)
}

fn is_password_short_p_command(cmd: &str) -> bool {
    matches!(
        cmd,
        "mysql" | "mariadb" | "mysqldump" | "sshpass" | "7z" | "7za" | "unzip" | "zip" | "net"
    )
}

fn is_http_user_flag_command(cmd: &str) -> bool {
    matches!(cmd, "curl" | "wget" | "http" | "https" | "xh" | "httpie")
}

fn is_prose_bearer_word(token: &str) -> bool {
    let cleaned = token
        .trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')' | '(' | ']' | '['))
        .to_ascii_lowercase();
    matches!(
        cleaned.as_str(),
        "token"
            | "tokens"
            | "auth"
            | "authentication"
            | "authorization"
            | "header"
            | "headers"
            | "guide"
            | "tutorial"
            | "scheme"
            | "flow"
            | "rfc"
            | "rfc6750"
            | "spec"
            | "oauth"
            | "oauth2"
            | "oauth2.0"
            | "oauth1"
            | "oauth1.0"
            | "oidc"
            | "jwt"
            | "http"
            | "https"
            | "example"
            | "format"
            | "prefix"
    ) || cleaned.starts_with("oauth")
        || cleaned.starts_with("rfc")
}

fn looks_like_standalone_secret(raw: &str) -> bool {
    let cleaned = raw.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | ',' | ';' | ')' | '(' | ']' | '[' | '}' | '{'
        )
    });
    if (cleaned.starts_with("sk-") && cleaned.len() >= 16)
        || (cleaned.starts_with("ghp_") && cleaned.len() >= 16)
        || (cleaned.starts_with("gho_") && cleaned.len() >= 16)
        || (cleaned.starts_with("ghu_") && cleaned.len() >= 16)
        || (cleaned.starts_with("ghs_") && cleaned.len() >= 16)
        || (cleaned.starts_with("ghr_") && cleaned.len() >= 16)
        || (cleaned.starts_with("github_pat_") && cleaned.len() >= 16)
        || (cleaned.starts_with("AIza") && cleaned.len() >= 20)
        || (cleaned.starts_with("xox") && cleaned.len() >= 16)
        || (cleaned.starts_with("glpat-") && cleaned.len() >= 16)
        || (cleaned.starts_with("npm_") && cleaned.len() >= 16)
        || (cleaned.starts_with("AKIA")
            && cleaned.len() == 20
            && cleaned.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return true;
    }
    // JWT (`eyJ... . ... . ...`) or Discord bot token (24+.6.27+).
    let mut parts = cleaned.split('.');
    if let (Some(p1), Some(p2), Some(p3), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    {
        let b64_like = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
        };
        if b64_like(p1) && b64_like(p2) && b64_like(p3) {
            if p1.starts_with("eyJ") && p1.len() >= 8 && p2.len() >= 8 && p3.len() >= 8 {
                return true;
            }
            if p1.len() >= 24 && p2.len() == 6 && p3.len() >= 27 {
                return true;
            }
        }
    }
    false
}

fn looks_like_partial_secret_prefix(raw: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AIza",
        "xox",
        "glpat-",
        "npm_",
        "AKIA",
        "eyJ",
        "-----",
    ];
    let cleaned = raw.trim_start_matches(['"', '\'', '(', '[', '{', '=']);
    if cleaned.is_empty() || cleaned.contains("[REDACTED") {
        return false;
    }
    if PREFIXES.iter().any(|prefix| cleaned.starts_with(prefix)) {
        return true;
    }
    // Hold back partial Discord/JWT token segments containing a dot and long base64 prefix.
    if let Some((first, rest)) = cleaned.split_once('.')
        && first.len() >= 20
        && !rest.is_empty()
        && first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
    {
        return true;
    }
    false
}

fn redact_pem_blocks(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        out.push_str(&rest[..begin_pos]);
        let after_begin = &rest[begin_pos..];
        if let Some(end_marker) = after_begin.find("-----END ") {
            let tail = &after_begin[end_marker..];
            let block_end = tail
                .find("-----")
                .and_then(|first| {
                    tail[first + 5..]
                        .find("-----")
                        .map(|second| first + 5 + second + 5)
                })
                .map_or(after_begin.len(), |offset| end_marker + offset);
            out.push_str("[REDACTED_KEY]");
            rest = &after_begin[block_end..];
        } else {
            out.push_str("[REDACTED_KEY]");
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn redact_query_params(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for (idx, part) in segment.split('&').enumerate() {
        if idx > 0 {
            out.push('&');
        }
        if let Some((key, val)) = part.split_once('=')
            && !val.is_empty()
            && (is_sensitive_key_name(key)
                || key.eq_ignore_ascii_case("key")
                || key.eq_ignore_ascii_case("code"))
        {
            out.push_str(key);
            out.push_str("=[REDACTED]");
        } else {
            out.push_str(part);
        }
    }
    out
}

fn redact_url_credentials_and_queries(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(scheme_pos) = rest.find("://") {
        let after_scheme = &rest[scheme_pos + 3..];
        let url_end = after_scheme
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ')' | '>' | ']' | ',' | ';' | '`')
            })
            .unwrap_or(after_scheme.len());
        let url_body = &after_scheme[..url_end];
        out.push_str(&rest[..scheme_pos + 3]);

        // Split authority from path/query/fragment.
        let auth_end = url_body.find(['/', '?', '#']).unwrap_or(url_body.len());
        let authority = &url_body[..auth_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("[REDACTED]@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        let remainder = &url_body[auth_end..];
        if let Some(q_pos) = remainder.find(['?', '#']) {
            out.push_str(&remainder[..=q_pos]);
            let q_and_frag = &remainder[q_pos + 1..];
            if let Some(f_pos) = q_and_frag.find('#') {
                out.push_str(&redact_query_params(&q_and_frag[..f_pos]));
                out.push('#');
                out.push_str(&redact_query_params(&q_and_frag[f_pos + 1..]));
            } else {
                out.push_str(&redact_query_params(q_and_frag));
            }
        } else {
            out.push_str(remainder);
        }
        rest = &after_scheme[url_end..];
    }
    out.push_str(rest);
    out
}

fn consume_value_span(slice: &str) -> usize {
    let bytes = slice.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    if matches!(bytes[0], b'"' | b'\'') {
        let quote = bytes[0];
        let mut idx = 1;
        while idx < bytes.len() {
            if bytes[idx] == b'\\' && idx + 1 < bytes.len() {
                idx += 2;
                continue;
            }
            if bytes[idx] == quote {
                return idx + 1;
            }
            idx += 1;
        }
        return bytes.len();
    }
    slice
        .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '}' | ']' | ')' | '&' | '|'))
        .unwrap_or(slice.len())
}

/// Structurally scans JSON `"key": value` pairs anywhere in `input`, including
/// compact whitespace-free objects such as `{"ok":1,"token":"FAKEVALUE"}` (H5).
fn redact_json_fields(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'"' {
            let span = consume_value_span(&input[idx..]);
            let inner_end = if span >= 2 && bytes[idx + span - 1] == b'"' {
                idx + span - 1
            } else {
                idx + span
            };
            let inner = &input[idx + 1..inner_end];
            let after_quote = &input[idx + span..];
            let trimmed_after = after_quote.trim_start();
            if is_sensitive_key_name(inner) && trimmed_after.starts_with(':') {
                let colon_offset = after_quote.len() - trimmed_after.len() + 1;
                let after_colon = &after_quote[colon_offset..];
                let ws_after_colon = after_colon.len() - after_colon.trim_start().len();
                let val_len = consume_value_span(&after_colon[ws_after_colon..]);
                out.push_str(&input[idx..idx + span + colon_offset + ws_after_colon]);
                out.push_str("[REDACTED]");
                idx += span + colon_offset + ws_after_colon + val_len;
                continue;
            }
            out.push_str(&input[idx..idx + span]);
            idx += span;
            continue;
        }
        let ch = input[idx..].chars().next().expect("valid char boundary");
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn try_redact_quoted_span(input: &str, idx: usize, depth: u8, out: &mut String) -> Option<usize> {
    let bytes = input.as_bytes();
    let ch = input[idx..].chars().next()?;
    if !matches!(ch, '"' | '\'') {
        return None;
    }
    let span = consume_value_span(&input[idx..]);
    let has_closing = span >= 2 && bytes[idx + span - 1] == bytes[idx];
    let inner_end = if has_closing {
        idx + span - 1
    } else {
        idx + span
    };
    let inner = &input[idx + 1..inner_end];
    if let Some(colon) = inner.find(':')
        && !inner[colon..].starts_with("://")
        && inner.find('=').is_none_or(|eq| colon < eq)
    {
        let header_name = inner[..colon].trim();
        if is_sensitive_key_name(header_name) {
            out.push(ch);
            out.push_str(header_name);
            out.push_str(": ");
            if !is_cookie_header(header_name) {
                let val = inner[colon + 1..].trim_start();
                if let Some((scheme, rest)) = val.split_once(char::is_whitespace)
                    && is_auth_scheme(scheme)
                    && !rest.trim().is_empty()
                {
                    out.push_str(scheme);
                    out.push(' ');
                }
            }
            out.push_str("[REDACTED]");
            if has_closing {
                out.push(ch);
            }
            return Some(idx + span);
        }
    }
    out.push(ch);
    if looks_like_standalone_secret(inner) {
        out.push_str("[REDACTED]");
    } else if depth < 2 {
        // Recursively inspect nested commands inside quotes (`sh -c 'export PASSWORD=...'`, H5).
        out.push_str(&redact_headers_and_kv(inner, depth + 1));
    } else {
        out.push_str(inner);
    }
    if has_closing {
        out.push(ch);
    }
    Some(idx + span)
}

fn header_value_end(slice: &str) -> usize {
    // Stop at newline, shell operator, or next CLI flag (` -` / ` --`).
    let mut end = slice.find(['\n', '\r']).unwrap_or(slice.len());
    let line = &slice[..end];
    for pat in [" --", " -", " &&", " ||", ";", "|"] {
        if let Some(pos) = line.find(pat) {
            end = end.min(pos);
        }
    }
    end
}

fn redact_header_value_inline(input: &str, mut next: usize, key: &str, out: &mut String) -> usize {
    let rest = &input[next..];
    let ws_len = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    out.push_str(&rest[..ws_len]);
    next += ws_len;
    if next >= input.len() {
        return next;
    }
    if is_cookie_header(key) {
        // Redact the entire Cookie header value through end-of-line so multiple cookies never leak (H5).
        let line_len = input[next..]
            .find(['\n', '\r'])
            .unwrap_or(input.len() - next);
        if line_len > 0 {
            out.push_str("[REDACTED]");
            next += line_len;
        }
        return next;
    }
    let val_rest = &input[next..];
    let next_tok_len = val_rest.find(char::is_whitespace).unwrap_or(val_rest.len());
    let next_tok = &val_rest[..next_tok_len];
    if is_auth_scheme(next_tok) {
        let after_scheme_idx = next + next_tok_len;
        let after_scheme = &input[after_scheme_idx..];
        let ws2 = after_scheme.len() - after_scheme.trim_start_matches([' ', '\t']).len();
        if ws2 > 0 && after_scheme_idx + ws2 < input.len() {
            out.push_str(next_tok);
            out.push_str(&after_scheme[..ws2]);
            next = after_scheme_idx + ws2;
            let val_len = if is_authorization_header(key) {
                header_value_end(&input[next..])
            } else {
                consume_value_span(&input[next..])
            };
            if val_len > 0 {
                out.push_str("[REDACTED]");
                next += val_len;
            }
            return next;
        }
    }
    // For Authorization / Proxy-Authorization with any unrecognized scheme (e.g. `Authorization: CustomScheme SECRET`),
    // redact the full header value up to EOL / next CLI flag so credentials never leak (H5).
    let val_len = if is_authorization_header(key) {
        header_value_end(&input[next..])
    } else {
        consume_value_span(&input[next..])
    };
    if val_len > 0 {
        out.push_str("[REDACTED]");
        next += val_len;
    }
    next
}

/// Finds the next unquoted delimiter (`;`, `&`, `,`, `|`, whitespace) starting at `start` (H5).
fn find_unquoted_kv_delim(tok: &str, start: usize) -> usize {
    let bytes = tok.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if matches!(b, b'"' | b'\'') {
            quote = Some(b);
        } else if matches!(b, b';' | b'&' | b',' | b'|') || b.is_ascii_whitespace() {
            return i;
        }
        i += 1;
    }
    tok.len()
}

fn redact_glued_kv_token(
    input: &str,
    idx: usize,
    tok: &str,
    cmd_name: Option<&str>,
    out: &mut String,
) -> Option<usize> {
    if !tok.contains('=') {
        return None;
    }
    let mut matched_any = false;
    let mut rendered = String::with_capacity(tok.len());
    let mut rel = 0;
    let bytes = tok.as_bytes();
    while rel < bytes.len() {
        let seg_end = find_unquoted_kv_delim(tok, rel);
        let seg = &tok[rel..seg_end];
        if let Some(eq_rel) = seg.find('=') {
            let before_eq = &seg[..eq_rel];
            let key_start = before_eq.rfind(['(', '{', '[']).map_or(0, |pos| pos + 1);
            let key = &before_eq[key_start..];
            let val_part = &seg[eq_rel + 1..];
            let is_user_eq_flag = matches!(key.to_ascii_lowercase().as_str(), "--user" | "-u")
                && (cmd_name.is_some_and(is_http_user_flag_command) || val_part.contains(':'));
            if is_sensitive_key_name(key) || is_user_eq_flag {
                let val_abs = idx + rel + eq_rel + 1;
                if val_abs < input.len()
                    && matches!(input.as_bytes()[val_abs], b'"' | b'\'')
                    && seg_end == tok.len()
                {
                    let val_len = consume_value_span(&input[val_abs..]);
                    if val_len > 0 {
                        rendered.push_str(before_eq);
                        rendered.push_str("=[REDACTED]");
                        out.push_str(&rendered);
                        return Some(val_abs + val_len);
                    }
                }
                if val_part.is_empty() {
                    rendered.push_str(seg);
                } else {
                    matched_any = true;
                    rendered.push_str(before_eq);
                    rendered.push_str("=[REDACTED]");
                }
            } else if looks_like_standalone_secret(val_part) {
                matched_any = true;
                rendered.push_str(before_eq);
                rendered.push_str("=[REDACTED]");
            } else {
                rendered.push_str(seg);
            }
        } else if looks_like_standalone_secret(seg) {
            matched_any = true;
            rendered.push_str("[REDACTED]");
        } else {
            rendered.push_str(seg);
        }
        if seg_end < tok.len() {
            rendered.push(tok[seg_end..].chars().next().expect("delimiter char"));
            rel = seg_end + 1;
        } else {
            rel = tok.len();
        }
    }
    if matched_any {
        out.push_str(&rendered);
        Some(idx + tok.len())
    } else {
        None
    }
}

fn try_redact_unquoted_header_or_kv(
    input: &str,
    idx: usize,
    tok: &str,
    cmd_name: Option<&str>,
    out: &mut String,
) -> Option<usize> {
    let tok_len = tok.len();
    if let Some(value) = tok.strip_prefix("-u")
        && !value.is_empty()
        && (cmd_name.is_some_and(is_http_user_flag_command) || value.contains(':'))
    {
        out.push_str("-u[REDACTED]");
        // A quoted attached value (`-u"alice:secret value"`) may span spaces up to its close.
        let line_end = input[idx..]
            .find(['\n', '\r'])
            .map_or(input.len(), |p| idx + p);
        return Some(find_unquoted_kv_delim(&input[..line_end], idx + 2));
    }
    // Whitespace on either side of '=' can split the assignment into three tokens.
    let eq_pos = tok.find('=');
    let key = &tok[..eq_pos.unwrap_or(tok_len)];
    if (eq_pos.is_none() || tok.ends_with('='))
        && is_sensitive_key_name(key)
        && let Some(rhs) = input[idx + key.len()..]
            .trim_start_matches([' ', '\t'])
            .strip_prefix('=')
    {
        let value = rhs.trim_start_matches([' ', '\t']);
        let start = input.len() - value.len();
        let len = consume_value_span(value);
        out.push_str(&input[idx..start]);
        if len > 0 {
            out.push_str("[REDACTED]");
        }
        return Some(start + len);
    }
    // Unquoted `Header:` followed by space + value (`Authorization: Bot ...`, `Cookie: a=1; sid=...`).
    if eq_pos.is_none()
        && let Some(key) = tok.strip_suffix(':')
        && is_sensitive_key_name(key)
    {
        out.push_str(tok);
        let next = redact_header_value_inline(input, idx + tok_len, key, out);
        return Some(next);
    }
    // `Header:Value` without space (`Authorization:Bearer FAKEVALUE`, `X-Api-Key:secret123`).
    // Only match when `:` precedes any `=` so `PASSWORD=Alpha:Beta` stays a KV pair (H5).
    if let Some(colon_pos) = tok.find(':')
        && !tok[colon_pos..].starts_with("://")
        && eq_pos.is_none_or(|eq| colon_pos < eq)
    {
        let key = &tok[..colon_pos];
        let val_start = idx + colon_pos + 1;
        if is_sensitive_key_name(key) && val_start < input.len() {
            out.push_str(key);
            out.push(':');
            let next = redact_header_value_inline(input, val_start, key, out);
            return Some(next);
        }
    }
    // Multi-segment `key=value` including glued delimiters (`a=1,PASSWORD=FAKEVALUE`, `PASSWORD="alpha,beta"`).
    redact_glued_kv_token(input, idx, tok, cmd_name, out)
}

fn looks_like_bearer_secret(token: &str) -> bool {
    let cleaned = token.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')' | ']'));
    if cleaned.len() < 4 || is_prose_bearer_word(cleaned) {
        return false;
    }
    cleaned.bytes().any(|b| b.is_ascii_digit())
        || cleaned.contains('.')
        || cleaned.contains('_')
        || cleaned.contains('-')
        || (cleaned.bytes().any(|b| b.is_ascii_uppercase())
            && cleaned.bytes().any(|b| b.is_ascii_lowercase()))
        || (cleaned.len() >= 4
            && cleaned
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
}

#[allow(
    clippy::too_many_lines,
    reason = "single-pass command/header/kv scanner preserves command context and shell separator boundaries"
)]
fn redact_headers_and_kv(input: &str, depth: u8) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    let bytes = input.as_bytes();
    let mut redact_next_arg = false;
    let mut after_header_flag = false;
    let mut cmd_name: Option<String> = None;
    while idx < bytes.len() {
        let ch = input[idx..].chars().next().expect("valid char boundary");
        if ch.is_whitespace() {
            if matches!(ch, '\n' | '\r') {
                cmd_name = None;
                after_header_flag = false;
            }
            out.push(ch);
            idx += ch.len_utf8();
            continue;
        }
        if redact_next_arg {
            let consumed = consume_value_span(&input[idx..]);
            out.push_str("[REDACTED]");
            idx += consumed.max(1);
            redact_next_arg = false;
            after_header_flag = false;
            continue;
        }
        if let Some(next_idx) = try_redact_quoted_span(input, idx, depth, &mut out) {
            idx = next_idx;
            after_header_flag = false;
            continue;
        }
        let tok_len = input[idx..]
            .find(char::is_whitespace)
            .unwrap_or(input.len() - idx);
        let raw_tok = &input[idx..idx + tok_len];
        if is_pure_shell_operator(raw_tok) {
            cmd_name = None;
            after_header_flag = false;
            out.push_str(raw_tok);
            idx += tok_len;
            continue;
        }
        // H5: NEVER bypass redaction on tokens ending with `;` or `|` (e.g. `PASSWORD=FAKEVALUE;`).
        let (tok, trail) = split_trailing_shell_ops(raw_tok);
        let core_len = tok.len();
        if cmd_name.is_none() && !tok.contains('=') && !tok.starts_with('-') {
            let normalized = normalized_command_name(tok);
            if !matches!(
                normalized.as_str(),
                "sudo" | "env" | "command" | "nohup" | "export"
            ) {
                cmd_name = Some(normalized);
            }
        }
        let was_header_flag = after_header_flag;
        after_header_flag = matches!(tok, "-H" | "--header") && trail.is_empty();
        let next_peek = if trail.is_empty() {
            input[idx + tok_len..]
                .trim_start_matches([' ', '\t'])
                .split_whitespace()
                .next()
                .unwrap_or("")
        } else {
            ""
        };
        let is_ctx_p = tok == "-p" && cmd_name.as_deref().is_some_and(is_password_short_p_command);
        let is_ctx_a = tok == "-a" && cmd_name.as_deref() == Some("redis-cli");
        let is_ctx_user = matches!(tok, "-u" | "--user")
            && (cmd_name.as_deref().is_some_and(is_http_user_flag_command)
                || (next_peek.contains(':') && !next_peek.starts_with('-')));
        if trail.is_empty()
            && (is_sensitive_flag(tok)
                || is_ctx_p
                || is_ctx_a
                || is_ctx_user
                || (was_header_flag && is_auth_scheme(tok)))
        {
            out.push_str(tok);
            redact_next_arg = true;
            idx += tok_len;
            continue;
        }
        if trail.is_empty()
            && tok.eq_ignore_ascii_case("bearer")
            && looks_like_bearer_secret(next_peek)
        {
            out.push_str(tok);
            redact_next_arg = true;
            idx += tok_len;
            continue;
        }
        if let Some(next_idx) =
            try_redact_unquoted_header_or_kv(input, idx, tok, cmd_name.as_deref(), &mut out)
        {
            if next_idx == idx + core_len && !trail.is_empty() {
                out.push_str(trail);
                cmd_name = None;
                after_header_flag = false;
                idx += tok_len;
            } else {
                idx = next_idx;
            }
            continue;
        }
        if looks_like_standalone_secret(tok) {
            out.push_str("[REDACTED]");
        } else {
            out.push_str(tok);
        }
        if !trail.is_empty() {
            out.push_str(trail);
            cmd_name = None;
            after_header_flag = false;
        }
        idx += tok_len;
    }
    out
}

/// Masks secret credentials (tokens, API keys, auth headers, cookies, URL userinfo & query
/// secrets, JSON secret fields, PEM blocks, and nested quoted/unquoted flags/kv pairs) while
/// preserving non-secret UX text (H5, R3-L2).
#[must_use]
pub(crate) fn redact_sensitive_text(raw: &str) -> String {
    let no_pem = redact_pem_blocks(raw);
    let no_url = redact_url_credentials_and_queries(&no_pem);
    let no_json = redact_json_fields(&no_url);
    redact_headers_and_kv(&no_json, 0)
}

fn prev_non_ws_token(before: &str) -> &str {
    before.split_whitespace().last().unwrap_or("")
}

fn authority_terminator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '/' | '?' | '#' | '@' | ')' | ']' | '}' | '"' | '\'' | '>' | ',' | ';' | '`'
        )
}

fn unfinished_authority(token: &str) -> Option<usize> {
    let start = token.rfind("://")? + 3;
    (!token[start..].contains(authority_terminator)).then_some(start)
}

/// Applies `redact_sensitive_text` and additionally holds back any trailing incomplete
/// credential context (partial URL userinfo, partial Bearer/Basic/-u value, partial secret
/// prefix) while streaming deltas are still arriving. Strictly UTF-8 char-boundary safe (R4-H1, H5).
#[must_use]
pub(crate) fn redact_streaming_text(raw: &str) -> String {
    let redacted = redact_sensitive_text(raw);
    if raw.is_empty() || raw.ends_with(char::is_whitespace) {
        return redacted;
    }
    // R4-H1: advance past the FULL UTF-8 width of the whitespace char (handles U+3000, U+00A0, etc.).
    let split_at = redacted
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let before = &redacted[..split_at];
    let tail_tok = &redacted[split_at..];

    if let Some(start) = unfinished_authority(tail_tok) {
        return format!("{before}{}[…]", &tail_tok[..start]);
    }

    // Hold back trailing partial value after `Bearer`/`bearer` or `-u`/`--user`.
    let prev = prev_non_ws_token(before);
    if !tail_tok.contains("[REDACTED") {
        if prev.eq_ignore_ascii_case("bearer") && !is_prose_bearer_word(tail_tok) {
            let uppercase_scheme = matches!(prev, "Bearer" | "BEARER");
            let cred_shaped = tail_tok.bytes().any(|b| {
                b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
            });
            if uppercase_scheme || cred_shaped {
                let mut held = before.to_owned();
                held.push_str("[…]");
                return held;
            }
        }
        if matches!(prev, "-u" | "--user") {
            let mut held = before.to_owned();
            held.push_str("[…]");
            return held;
        }
    }

    if looks_like_partial_secret_prefix(tail_tok) {
        let mut held = before.to_owned();
        held.push_str("[…]");
        return held;
    }
    redacted
}

pub(crate) fn format_elapsed(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

#[derive(Default)]
enum ThoughtMode {
    #[default]
    Normal,
    Pem,
    UrlUserinfo,
    SecretUntilWs,
    SecretUntilEol,
    SecretQuote {
        quote: u8,
        escaped: bool,
    },
}

#[derive(Default)]
struct ThoughtStream {
    buf: String,
    mode: ThoughtMode,
    pem_tail: String,
    #[cfg(test)]
    compactions: usize,
}

fn find_unclosed_quote(line: &str) -> Option<(u8, bool, usize)> {
    let mut open = None;
    let mut escaped = false;
    for (i, b) in line.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if open.is_some() && b == b'\\' {
            escaped = true;
        } else if open.is_some_and(|(q, _)| q == b) {
            open = None;
        } else if open.is_none() && matches!(b, b'"' | b'\'') {
            open = Some((b, i));
        }
    }
    open.map(|(quote, pos)| (quote, escaped, pos))
}

fn line_has_http_user_command(line: &str) -> bool {
    line.split_whitespace()
        .next()
        .is_some_and(|cmd| is_http_user_flag_command(&normalized_command_name(cmd)))
}

/// Attached `-u` value (`-ualice:secret`, `curl -u"...`) that the redactor masks.
fn is_attached_user_value(tok: &str, line: &str) -> bool {
    tok.strip_prefix("-u").is_some_and(|value| {
        !value.is_empty() && (value.contains(':') || line_has_http_user_command(line))
    })
}

/// Whether the text before an unclosed quote opens a credential value (`KEY = "`,
/// `$env:KEY="`, `--user="`, `Authorization: "`, `curl -u "`, `curl -u"`, `-ualice:"`).
fn quote_opens_secret(line_before_quote: &str) -> bool {
    let lhs = line_before_quote.trim_end_matches([' ', '\t']);
    let tok = lhs.rsplit(char::is_whitespace).next().unwrap_or("");
    if is_attached_user_value(tok, lhs) || (tok == "-u" && line_has_http_user_command(lhs)) {
        return true;
    }
    lhs.strip_suffix(['=', ':']).is_some_and(|key| {
        let key = key.trim_end_matches([' ', '\t']);
        let key = key
            .rsplit(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | ',' | '(' | '{' | '['))
            .next()
            .unwrap_or("");
        is_sensitive_key_name(key) || matches!(key.to_ascii_lowercase().as_str(), "--user" | "-u")
    })
}

fn active_tail_has_sensitive_context(buf: &str) -> bool {
    let split_at = buf
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let before = &buf[..split_at];
    let tail_tok = &buf[split_at..];
    if unfinished_authority(tail_tok).is_some()
        || looks_like_partial_secret_prefix(tail_tok)
        || looks_like_standalone_secret(tail_tok)
    {
        return true;
    }
    if let Some(eq_pos) = tail_tok.find('=') {
        let before_eq = &tail_tok[..eq_pos];
        let key_start = before_eq
            .rfind([';', '&', ',', '(', '{', '['])
            .map_or(0, |pos| pos + 1);
        let key = &before_eq[key_start..];
        if is_sensitive_key_name(key)
            || matches!(key.to_ascii_lowercase().as_str(), "--user" | "-u")
        {
            return true;
        }
    }
    let prev = prev_non_ws_token(before);
    let line = before.rsplit(['\n', '\r']).next().unwrap_or(before);
    // Spaced assignments (`KEY = value`, `KEY =value`, `KEY= value`) and attached `-u` values.
    let spaced_key = if prev == "=" {
        prev_non_ws_token(before.trim_end().strip_suffix('=').unwrap_or(""))
    } else if tail_tok.starts_with('=') {
        prev
    } else {
        prev.strip_suffix('=').unwrap_or("")
    };
    is_sensitive_key_name(spaced_key)
        || is_attached_user_value(tail_tok, line)
        || is_sensitive_flag(prev)
        || prev.eq_ignore_ascii_case("bearer")
        || matches!(prev, "-u" | "--user")
        || prev.strip_suffix(':').is_some_and(is_sensitive_key_name)
}

impl ThoughtStream {
    fn append(&mut self, mut chunk: &str) {
        while !chunk.is_empty() {
            if matches!(self.mode, ThoughtMode::Pem) {
                self.pem_tail.push_str(chunk);
                if let Some(end_pos) = self.pem_tail.find("-----END ")
                    && let Some(close_rel) = self.pem_tail[end_pos + 9..].find("-----")
                {
                    let after_end = end_pos + 9 + close_rel + 5;
                    let remainder = self.pem_tail[after_end..].to_owned();
                    self.mode = ThoughtMode::Normal;
                    self.pem_tail.clear();
                    if !remainder.is_empty() {
                        self.append(&remainder);
                    }
                    return;
                }
                if self.pem_tail.len() > 128 {
                    let mut cut = self.pem_tail.len() - 64;
                    while !self.pem_tail.is_char_boundary(cut) {
                        cut += 1;
                    }
                    self.pem_tail.drain(..cut);
                }
                return;
            }
            if matches!(self.mode, ThoughtMode::UrlUserinfo) {
                if let Some(pos) = chunk.find(authority_terminator) {
                    let ch = chunk[pos..].chars().next().expect("boundary char");
                    self.mode = ThoughtMode::Normal;
                    if ch == '@' {
                        if let Some(stripped) = self.buf.strip_suffix("[…]") {
                            self.buf = format!("{stripped}[REDACTED]@");
                        } else {
                            self.buf.push_str("[REDACTED]@");
                        }
                        chunk = &chunk[pos + 1..];
                    } else {
                        chunk = &chunk[pos..];
                    }
                    continue;
                }
                return;
            }
            if matches!(self.mode, ThoughtMode::SecretUntilEol) {
                if let Some(nl) = chunk.find(['\n', '\r']) {
                    self.mode = ThoughtMode::Normal;
                    chunk = &chunk[nl..];
                    continue;
                }
                return;
            }
            if let ThoughtMode::SecretQuote {
                quote,
                ref mut escaped,
            } = self.mode
            {
                let closed = chunk.bytes().position(|b| {
                    if *escaped {
                        *escaped = false;
                        return false;
                    }
                    *escaped = b == b'\\';
                    b == quote
                });
                let Some(end) = closed else { return };
                self.mode = ThoughtMode::Normal;
                chunk = &chunk[end + 1..];
                continue;
            }
            if matches!(self.mode, ThoughtMode::SecretUntilWs) {
                if let Some(end) = chunk.find(|c: char| {
                    c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '}' | '&')
                }) {
                    self.mode = ThoughtMode::Normal;
                    chunk = &chunk[end..];
                    continue;
                }
                return;
            }
            self.buf.push_str(chunk);
            self.compact_if_oversized();
            return;
        }
    }

    /// Redacts BEFORE truncating using explicit syntactic state (PEM, URL userinfo,
    /// Cookie/Auth line, quoted secret, unquoted secret) so arbitrarily long credentials
    /// (>20KiB) never lose their sensitive context when the prefix trims (H5).
    fn compact_if_oversized(&mut self) {
        const MAX_RAW_BUF: usize = 4 * THOUGHT_TAIL * 4;
        const KEEP_BUF: usize = 2 * THOUGHT_TAIL * 4;
        if self.buf.len() <= MAX_RAW_BUF {
            return;
        }
        #[cfg(test)]
        {
            self.compactions = self.compactions.saturating_add(1);
        }
        // 1. Unclosed PEM block.
        if let Some(begin_pos) = self.buf.rfind("-----BEGIN ")
            && !self.buf[begin_pos..].contains("-----END ")
        {
            let prefix = redact_sensitive_text(&self.buf[..begin_pos]);
            self.buf = format!("{prefix}[REDACTED_KEY]");
            self.mode = ThoughtMode::Pem;
            self.pem_tail.clear();
            self.trim_redacted_prefix(KEEP_BUF);
            return;
        }
        let split_at = self
            .buf
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8());
        let tail_tok = &self.buf[split_at..];
        // 2. Even colonless userinfo is sensitive until the authority ends.
        if unfinished_authority(tail_tok).is_some() {
            self.buf = redact_streaming_text(&self.buf);
            self.mode = ThoughtMode::UrlUserinfo;
            self.trim_redacted_prefix(KEEP_BUF);
            return;
        }
        let tail_line = self.buf.rsplit(['\n', '\r']).next().unwrap_or(&self.buf);
        let tail_line_lower = tail_line.to_ascii_lowercase();
        let ends_clean = self.buf.ends_with(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '}' | '&')
        });
        // 3. Unclosed Cookie / Authorization header line.
        if !self.buf.ends_with(['\n', '\r'])
            && (tail_line_lower.contains("cookie:")
                || tail_line_lower.contains("authorization:")
                || tail_line_lower.contains("proxy-authorization:"))
        {
            self.buf = redact_streaming_text(&self.buf);
            self.mode = ThoughtMode::SecretUntilEol;
            self.trim_redacted_prefix(KEEP_BUF);
            return;
        }
        // 4. Unclosed quoted secret value (even if chunk ends on whitespace/comma inside quotes).
        if let Some((quote, escaped, open_pos)) = find_unclosed_quote(tail_line)
            && (active_tail_has_sensitive_context(&self.buf)
                || quote_opens_secret(&tail_line[..open_pos])
                || tail_line_lower.contains("password")
                || tail_line_lower.contains("secret")
                || tail_line_lower.contains("token"))
        {
            self.buf = redact_streaming_text(&self.buf);
            self.mode = ThoughtMode::SecretQuote { quote, escaped };
            self.trim_redacted_prefix(KEEP_BUF);
            return;
        }
        // 5. Active unquoted secret token.
        if !ends_clean && active_tail_has_sensitive_context(&self.buf) {
            self.buf = redact_streaming_text(&self.buf);
            self.mode = ThoughtMode::SecretUntilWs;
            self.trim_redacted_prefix(KEEP_BUF);
            return;
        }
        // 5. Ordinary text: redact complete prefix before the trailing token, then trim.
        if split_at > 0 {
            let mut next = redact_sensitive_text(&self.buf[..split_at]);
            next.push_str(&self.buf[split_at..]);
            self.buf = next;
        }
        self.trim_redacted_prefix(KEEP_BUF);
    }

    fn trim_redacted_prefix(&mut self, keep_bytes: usize) {
        if self.buf.len() <= keep_bytes {
            return;
        }
        let mut cut = self.buf.len() - keep_bytes;
        while !self.buf.is_char_boundary(cut) {
            cut += 1;
        }
        if let Some(ws_rel) = self.buf[cut..].find(char::is_whitespace)
            && ws_rel < keep_bytes / 2
        {
            let ch = self.buf[cut + ws_rel..].chars().next().expect("ws char");
            cut += ws_rel + ch.len_utf8();
        }
        self.buf.drain(..cut);
    }

    fn render_streaming(&self) -> String {
        redact_streaming_text(&self.buf)
    }

    #[cfg(test)]
    const fn len(&self) -> usize {
        self.buf.len()
    }
}

struct Tool {
    seq: usize,
    id: String,
    name: String,
    title: String,
    status: String,
    started: Instant,
    finished: Option<Duration>,
}

pub(crate) struct Card {
    subject: &'static str,
    footer: &'static str,
    started: Instant,
    last_activity: Instant,
    thought: ThoughtStream,
    active_tools: HashMap<String, Tool>,
    completed_tools: VecDeque<Tool>,
    total_tools: usize,
}

/// Whitespace-collapsed last `max` characters, `…`-prefixed when cut.
fn tail(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = flat.chars().count();
    if count <= max {
        return flat;
    }
    let kept: String = flat.chars().skip(count - max).collect();
    format!("…{kept}")
}

fn bound_tool_id(id: &str) -> String {
    if id.chars().count() <= MAX_STORED_TOOL_ID {
        return id.to_owned();
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let prefix: String = id.chars().take(MAX_STORED_TOOL_ID - 17).collect();
    format!("{prefix}#{hash:016x}")
}

fn head(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let kept: String = flat.chars().take(max).collect();
    format!("{kept}…")
}

impl Card {
    pub(crate) fn with_chrome(subject: &'static str, footer: &'static str) -> Self {
        let now = Instant::now();
        Self {
            subject,
            footer,
            started: now,
            last_activity: now,
            thought: ThoughtStream::default(),
            active_tools: HashMap::new(),
            completed_tools: VecDeque::new(),
            total_tools: 0,
        }
    }

    pub(crate) fn touch_activity(&mut self) {
        self.last_activity = Instant::now();
    }

    pub(crate) fn append_thought(&mut self, chunk: &str) -> bool {
        self.last_activity = Instant::now();
        if chunk.is_empty() {
            return false;
        }
        self.thought.append(chunk);
        true
    }

    pub(crate) fn upsert_tool(
        &mut self,
        id: &str,
        name: Option<String>,
        title: Option<String>,
        status: Option<String>,
        duration_override: Option<Duration>,
    ) {
        let now = Instant::now();
        self.last_activity = now;
        let key = bound_tool_id(id);
        let bounded_name = name.map(|v| head(&redact_sensitive_text(&v), MAX_STORED_TOOL_NAME));
        let bounded_title = title.map(|v| head(&redact_sensitive_text(&v), MAX_STORED_TOOL_TITLE));
        if let Some(tool) = self.active_tools.get_mut(&key) {
            if let Some(value) = bounded_name {
                tool.name = value;
            }
            if let Some(value) = bounded_title {
                tool.title = value;
            }
            if let Some(value) = status {
                tool.status = value;
            }
            if matches!(tool.status.as_str(), "completed" | "failed") {
                if let Some(duration) = duration_override {
                    tool.finished = Some(duration);
                } else if tool.finished.is_none() {
                    tool.finished = Some(now.saturating_duration_since(tool.started));
                }
                if let Some(done_tool) = self.active_tools.remove(&key) {
                    self.push_completed_tool(done_tool);
                }
            }
            return;
        }
        if let Some(tool) = self.completed_tools.iter_mut().rev().find(|t| t.id == key) {
            if let Some(value) = bounded_name {
                tool.name = value;
            }
            if let Some(value) = bounded_title {
                tool.title = value;
            }
            if let Some(value) = status {
                tool.status = value;
            }
            if let Some(duration) = duration_override {
                tool.finished = Some(duration);
            }
            return;
        }
        let seq = self.total_tools;
        self.total_tools = self.total_tools.saturating_add(1);
        let status = status.unwrap_or_else(|| "in_progress".into());
        let is_done = matches!(status.as_str(), "completed" | "failed");
        let finished = is_done.then(|| duration_override.unwrap_or(Duration::ZERO));
        let tool = Tool {
            seq,
            id: key.clone(),
            name: bounded_name.unwrap_or_default(),
            title: bounded_title.unwrap_or_default(),
            status,
            started: now,
            finished,
        };
        if is_done {
            self.push_completed_tool(tool);
        } else {
            // L6: bound active_tools so missed completion updates cannot grow unboundedly.
            while self.active_tools.len() >= MAX_ACTIVE_TOOLS {
                let Some(oldest_key) = self
                    .active_tools
                    .iter()
                    .min_by_key(|(_, entry)| entry.seq)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                if let Some(mut evicted) = self.active_tools.remove(&oldest_key) {
                    evicted
                        .finished
                        .get_or_insert_with(|| now.saturating_duration_since(evicted.started));
                    self.push_completed_tool(evicted);
                }
            }
            self.active_tools.insert(key, tool);
        }
    }

    fn push_completed_tool(&mut self, tool: Tool) {
        while self.completed_tools.len() >= MAX_COMPLETED_TOOLS {
            self.completed_tools.pop_front();
        }
        self.completed_tools.push_back(tool);
    }

    fn tool_lines(&self, text: &mut String) {
        let mut recent: Vec<&Tool> = self
            .completed_tools
            .iter()
            .chain(self.active_tools.values())
            .collect();
        recent.sort_by_key(|tool| tool.seq);
        let skip = recent.len().saturating_sub(SHOWN_TOOLS);
        for tool in &recent[skip..] {
            let icon = match tool.status.as_str() {
                "completed" => "✅",
                "failed" => "❌",
                _ => "⏳",
            };
            let what = match (tool.name.is_empty(), tool.title.is_empty()) {
                (false, false) => format!("{} · {}", tool.name, tool.title),
                (false, true) => tool.name.clone(),
                (true, false) => tool.title.clone(),
                (true, true) => "도구".into(),
            };
            let redacted = redact_sensitive_text(&what);
            let elapsed = format_elapsed(tool.finished.unwrap_or_else(|| tool.started.elapsed()));
            let _ = write!(text, "\n- {icon} {} ({elapsed})", head(&redacted, 96));
        }
    }

    fn fit(text: String) -> String {
        if text.chars().count() <= MAX_CARD {
            return text;
        }
        text.chars().take(MAX_CARD).collect()
    }

    pub(crate) fn running(&self) -> String {
        let mut text = format!(
            "🧠 {} 추론 및 작업 중… ({} · 활동 {} 전)",
            self.subject,
            format_elapsed(self.started.elapsed()),
            format_elapsed(self.last_activity.elapsed()),
        );
        let redacted_thought = self.thought.render_streaming();
        let thought = tail(&redacted_thought, THOUGHT_TAIL);
        if thought.is_empty() {
            text.push_str("\n💭 생각 중…");
        } else {
            let _ = write!(text, "\n💭 생각 중: {thought}");
        }
        if self.total_tools > 0 {
            text.push_str("\n🔧 도구 실행:");
            self.tool_lines(&mut text);
        }
        text.push_str(self.footer);
        Self::fit(text)
    }

    /// The final card, e.g. `finished("✅ Codex 작업 완료")`.
    pub(crate) fn finished(&self, headline: &str) -> String {
        let mut text = format!(
            "{headline} ({} · 도구 {}회)",
            format_elapsed(self.started.elapsed()),
            self.total_tools
        );
        self.tool_lines(&mut text);
        Self::fit(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_card() -> Card {
        Card::with_chrome("Codex", "")
    }

    #[test]
    fn format_elapsed_formats_seconds_and_minutes() {
        assert_eq!(format_elapsed(Duration::from_secs(0)), "0s");
        assert_eq!(format_elapsed(Duration::from_secs(59)), "59s");
        assert_eq!(format_elapsed(Duration::from_mins(1)), "1m 00s");
        assert_eq!(format_elapsed(Duration::from_secs(125)), "2m 05s");
    }

    #[test]
    fn compacted_secret_preserves_escape_across_chunks() {
        let mut card = new_card();
        card.append_thought(&format!("PASSWORD=\"{}\\", "s".repeat(25 * 1024)));
        assert!(card.thought.compactions > 0);
        card.append_thought("\"STILL_SECRET_AFTER_ESCAPE\" VISIBLE_AFTER_CLOSE");
        let text = card.running();
        assert!(!text.contains("STILL_SECRET_AFTER_ESCAPE"));
        assert!(text.contains("VISIBLE_AFTER_CLOSE"));
    }

    #[test]
    fn compacted_spaced_quoted_and_attached_credentials_never_leak() {
        for (input, expected) in [
            (
                r#"curl -u"alice:FAKEVALUE ABC" -L && echo ok"#,
                "curl -u[REDACTED] -L && echo ok",
            ),
            ("curl -ualice:'FAKEVALUE ABC';ls", "curl -u[REDACTED];ls"),
        ] {
            assert_eq!(redact_sensitive_text(input), expected);
        }
        for prefix in ["API_KEY = \"", "curl -u\"", "curl -ualice:\""] {
            let mut t = ThoughtStream::default();
            t.append(&format!("{prefix}{}DUMMYONE", "a ".repeat(13000)));
            assert!(t.compactions > 0, "{prefix}");
            t.append(" DUMMYTWO\" VISIBLE_AFTER_CLOSE");
            let view = t.render_streaming();
            assert!(
                !view.contains("DUMMYONE") && !view.contains("DUMMYTWO"),
                "{prefix}: {view}"
            );
            assert!(view.contains("VISIBLE_AFTER_CLOSE"), "{prefix}: {view}");
        }
        for prefix in ["PASSWORD = ", "curl -ualice:"] {
            let mut t = ThoughtStream::default();
            t.append(&format!("{prefix}{}", "x".repeat(25 * 1024)));
            assert!(t.compactions > 0, "{prefix}");
            t.append("xxCONTINUED VISIBLE_AFTER_SPACE");
            let view = t.render_streaming();
            assert!(
                !view.contains("xxxx") && !view.contains("CONTINUED"),
                "{prefix}: {view}"
            );
            assert!(view.contains("VISIBLE_AFTER_SPACE"), "{prefix}: {view}");
        }
    }

    #[test]
    fn card_redacts_split_thought_secrets_and_caps_active_tools() {
        let mut card = new_card();
        card.append_thought("checking header Authorization: Bearer ");
        card.append_thought("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature12345");
        card.append_thought(" and sk-proj-");
        card.append_thought("abcdefghijklmnop123456");
        let rendered = card.running();
        assert!(!rendered.contains("signature12345"), "{rendered}");
        assert!(!rendered.contains("abcdefghijklmnop"), "{rendered}");
        assert!(rendered.contains("[REDACTED]"), "{rendered}");

        // L6: missing completion notifications must not grow active_tools beyond MAX_ACTIVE_TOOLS.
        for i in 0..40 {
            card.upsert_tool(
                &format!("long-id-{i}-{}", "x".repeat(120)),
                Some("cmd".into()),
                Some("echo ok".into()),
                Some("in_progress".into()),
                None,
            );
        }
        assert!(card.active_tools.len() <= MAX_ACTIVE_TOOLS);
        assert!(
            card.active_tools
                .keys()
                .all(|k| k.chars().count() <= MAX_STORED_TOOL_ID)
        );
        card.upsert_tool(
            "secret-tool",
            Some("shell".into()),
            Some("run --password=\"top secret\"".into()),
            Some("completed".into()),
            None,
        );
        let finished = card.finished("✅ 완료");
        assert!(!finished.contains("top secret"), "{finished}");
        assert!(finished.contains("도구 41회"), "{finished}");
    }

    #[test]
    fn card_shows_thought_tail_tool_states_and_final_summary() {
        let mut card = Card::with_chrome("Codex", "\n(중단: !stop)");
        let initial = card.running();
        assert!(
            initial.starts_with("🧠 Codex 추론 및 작업 중… (0s · 활동 0s 전)"),
            "{initial}"
        );
        assert!(initial.contains("\n💭 생각 중…\n"), "{initial}");
        assert!(!initial.contains("🔧"), "no tool section before tools");
        assert!(initial.ends_with("(중단: !stop)"));

        assert!(card.append_thought("Reading\nthe   README "));
        assert!(!card.append_thought(""));
        card.upsert_tool(
            "a",
            Some("read_file".into()),
            Some("read_file target".into()),
            Some("in_progress".into()),
            None,
        );
        card.upsert_tool(
            "b",
            Some("run".into()),
            Some("run target".into()),
            None,
            None,
        );
        // A partial update keeps name/title and only flips the status.
        card.upsert_tool("a", None, None, Some("completed".into()), None);
        card.upsert_tool("b", None, None, Some("failed".into()), None);
        let live = card.running();
        assert!(
            live.contains("\n💭 생각 중: Reading the README\n"),
            "{live}"
        );
        assert!(
            live.contains(
                "\n🔧 도구 실행:\n- ✅ read_file · read_file target (0s)\n- ❌ run · run target (0s)"
            ),
            "{live}"
        );
        let done = card.finished("✅ Codex 작업 완료");
        assert!(
            done.starts_with("✅ Codex 작업 완료 (0s · 도구 2회)"),
            "{done}"
        );
        assert!(done.contains("- ✅ read_file"), "{done}");
    }

    #[test]
    fn card_formatting_bounds_long_thoughts_and_many_tools() {
        let mut card = new_card();
        for _ in 0..40 {
            let _ = card.append_thought("가나다라마바사아자차카타파하 ".repeat(10).as_str());
        }
        for i in 0..12 {
            card.upsert_tool(
                &format!("t-{i}"),
                Some("shell".into()),
                Some("x".repeat(200)),
                Some("completed".into()),
                Some(Duration::from_secs(i)),
            );
        }
        let rendered = card.running();
        assert!(card.thought.len() <= 8 * THOUGHT_TAIL * 4);
        assert!(rendered.chars().count() <= MAX_CARD);
        assert!(rendered.contains('…'));
        assert_eq!(rendered.matches("\n- ✅ ").count(), SHOWN_TOOLS);
        assert!(card.finished("✅ 완료").contains("도구 12회"));
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "exhaustive UTF-8, split-boundary, long-truncation, and UX preservation matrix"
    )]
    fn redaction_covers_utf8_all_split_boundaries_long_truncation_and_ux_preservation() {
        // R4-H1: multi-byte whitespace (U+3000 ideographic space, U+00A0 NBSP), Hangul, emoji MUST NOT panic.
        for sample in [
            "a\u{3000}b",
            "한글\u{3000}테스트\u{00A0}🚀sk-123",
            "hello\u{00A0}world",
            "전각\u{3000}공백\u{3000}끝",
        ] {
            let mut card = new_card();
            card.append_thought(sample);
            let live = card.running();
            assert!(!live.is_empty());
        }

        // R3-L2 & H5: plain non-secret queries, flags, and shell commands MUST remain untouched.
        for clean in [
            "grep -u",
            "sort -u",
            "diff -u",
            "python -u",
            "grep -u \"foo bar\" notes.txt",
            "python -u \"my script.py\"",
            "basic rust tutorial",
            "bearer token guide",
            "bearer oauth2.0 guide",
            "cargo test -p cdr-runtime",
            "mkdir -p foo/bar",
            "--max-tokens=100",
            "model --max-tokens=2048 --input-tokens=512",
        ] {
            assert_eq!(
                redact_sensitive_text(clean),
                clean,
                "false-positive redaction on `{clean}`"
            );
            assert_eq!(
                redact_streaming_text(clean),
                clean,
                "streaming false-positive redaction on `{clean}`"
            );
        }

        // Exhaustive EVERY-character-boundary split test across all H5 counterexamples!
        let split_cases = [
            (r#"$env:PASSWORD = "FAKEVALUE""#, "FAKEVALUE"),
            (r#"PASSWORD = "FAKEVALUE""#, "FAKEVALUE"),
            ("$env:PASSWORD=FAKEVALUE", "FAKEVALUE"),
            ("export API_KEY = 'FAKEVALUE'; echo ok", "FAKEVALUE"),
            ("API_TOKENS=FAKEVALUE", "FAKEVALUE"),
            ("curl -ualice:FAKEVALUE", "FAKEVALUE"),
            (r#"curl -u"alice:FAKEVALUE ABC" -L"#, "ABC"),
            ("curl -u'alice:FAKEVALUE ABC' -L", "ABC"),
            (r#"curl -ualice:"FAKEVALUE ABC" -L"#, "ABC"),
            (
                "visit https://user:FAKEVALUE@example.invalid/v1 done",
                "FAKEVALUE",
            ),
            ("header Bearer DEMO12345 done", "DEMO12345"),
            ("header Bearer DEMO12345 done", "DEMO"),
            ("header bearer DEMO12345 done", "DEMO12345"),
            ("Authorization: Bot FAKEVALUE\nnext", "FAKEVALUE"),
            ("Authorization: CustomScheme FAKEVALUE\nnext", "FAKEVALUE"),
            ("a=1,PASSWORD=FAKEVALUE ok", "FAKEVALUE"),
            ("export PASSWORD=FAKEVALUE; echo ok", "FAKEVALUE"),
            ("export PASSWORD=FAKEVALUE|cat", "FAKEVALUE"),
            ("PASSWORD=\"alpha,beta\" ok", "alpha"),
            ("PASSWORD=\"alpha,beta\" ok", "beta"),
            ("PASSWORD=Alpha:Beta ok", "Alpha"),
            ("PASSWORD=Alpha:Beta ok", "Beta"),
            (
                "curl -u alice:FAKEVALUE https://example.invalid",
                "FAKEVALUE",
            ),
            (
                "curl --user=alice:FAKEVALUE https://example.invalid",
                "FAKEVALUE",
            ),
            (
                r#"curl "https://example.invalid/?token=FAKEVALUE""#,
                "FAKEVALUE",
            ),
            (r#"{"ok":1,"token":"FAKEVALUE"}"#, "FAKEVALUE"),
            ("Authorization:Bearer FAKEVALUE ok", "FAKEVALUE"),
            ("Cookie: a=A; sid=FAKEVALUE\nnext", "FAKEVALUE"),
            ("sh -c 'export PASSWORD=FAKEVALUE'", "FAKEVALUE"),
            ("key sk-proj-PARTIAL1234567890 done", "PARTIAL123"),
            (
                "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SIGSECRET999 done",
                "SIGSECRET999",
            ),
        ];
        for (input, secret) in split_cases {
            let full = redact_sensitive_text(input);
            assert!(
                !full.contains(secret),
                "full redact leaked `{secret}` in `{full}` from `{input}`"
            );
            // Verify tool titles never leak in either running() or finished().
            let mut tool_card = new_card();
            tool_card.upsert_tool(
                "t1",
                Some("shell".into()),
                Some(input.into()),
                Some("completed".into()),
                None,
            );
            assert!(
                !tool_card.running().contains(secret),
                "card.running() leaked `{secret}` from `{input}`"
            );
            assert!(
                !tool_card.finished("✅ 완료").contains(secret),
                "card.finished() leaked `{secret}` from `{input}`"
            );
            let boundaries: Vec<usize> = input
                .char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(input.len()))
                .collect();
            for &split in &boundaries[1..boundaries.len() - 1] {
                let mut card = new_card();
                card.append_thought(&input[..split]);
                let mid = card.running();
                assert!(
                    !mid.contains(secret),
                    "mid-split({split}) leaked `{secret}` in `{mid}` from `{input}`"
                );
                card.append_thought(&input[split..]);
                let end = card.running();
                assert!(
                    !end.contains(secret),
                    "post-split({split}) leaked `{secret}` in `{end}` from `{input}`"
                );
            }
            // Multi-piece (3-delta) streaming check.
            if boundaries.len() >= 4 {
                let b1 = boundaries[boundaries.len() / 3];
                let b2 = boundaries[(boundaries.len() * 2) / 3];
                let mut card3 = new_card();
                for piece in [&input[..b1], &input[b1..b2], &input[b2..]] {
                    card3.append_thought(piece);
                    let view = card3.running();
                    assert!(
                        !view.contains(secret),
                        "3-piece split leaked `{secret}` in `{view}` from `{input}`"
                    );
                }
            }
        }
    }

    #[test]
    fn thought_stream_over_24kib_compacts_password_pem_and_url_without_leaks() {
        // Real >24KiB streaming inputs (explicitly asserting `compactions > 0`, Round 5 H5 3.3).
        let mut long_pwd = new_card();
        long_pwd.append_thought("prefix PASSWORD=");
        let mut pushed_bytes = 0;
        for _ in 0..420 {
            let chunk = "SECRETCHUNK1234567890SECRETCHUNK1234567890SECRETCHUNK1234567890";
            pushed_bytes += chunk.len();
            long_pwd.append_thought(chunk);
            let live = long_pwd.running();
            assert!(!live.contains("SECRETCHUNK"), "long pwd leaked: {live}");
        }
        assert!(pushed_bytes > 24 * 1024);
        assert!(
            long_pwd.thought.compactions > 0,
            "PASSWORD test MUST trigger ThoughtStream compaction"
        );
        long_pwd.append_thought(" tail_ok");
        let after_pwd = long_pwd.running();
        assert!(after_pwd.contains("tail_ok"), "{after_pwd}");
        assert!(!after_pwd.contains("SECRETCHUNK"), "{after_pwd}");

        let mut long_pem = new_card();
        long_pem.append_thought("key -----BEGIN PRIVATE KEY-----\n");
        let mut pushed_bytes = 0;
        for _ in 0..520 {
            let chunk = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQ\n";
            pushed_bytes += chunk.len();
            long_pem.append_thought(chunk);
            let live = long_pem.running();
            assert!(!live.contains("MIIEvQIBADAN"), "long PEM leaked: {live}");
        }
        assert!(pushed_bytes > 24 * 1024);
        assert!(
            long_pem.thought.compactions > 0,
            "PEM test MUST trigger ThoughtStream compaction"
        );
        long_pem.append_thought("-----END PRIVATE KEY-----\nafter_pem");
        let after_pem = long_pem.running();
        assert!(after_pem.contains("after_pem"), "{after_pem}");
        assert!(!after_pem.contains("MIIEvQIBADAN"), "{after_pem}");

        let mut long_url = new_card();
        long_url.append_thought("visit https://user:");
        let mut pushed_bytes = 0;
        for _ in 0..420 {
            let chunk = "URLSECRET1234567890URLSECRET1234567890URLSECRET1234567890123";
            pushed_bytes += chunk.len();
            long_url.append_thought(chunk);
            let live = long_url.running();
            assert!(
                !live.contains("URLSECRET"),
                "long URL userinfo leaked: {live}"
            );
        }
        assert!(pushed_bytes > 24 * 1024);
        assert!(
            long_url.thought.compactions > 0,
            "URL test MUST trigger ThoughtStream compaction"
        );
        long_url.append_thought("FAKEVALUE");
        assert!(!long_url.running().contains("FAKEVALUE"));
        long_url.append_thought("@example.invalid/v1 done");
        let after_url = long_url.running();
        assert!(!after_url.contains("URLSECRET"), "{after_url}");
        assert!(!after_url.contains("FAKEVALUE"), "{after_url}");
        assert!(
            after_url.contains("[REDACTED]@example.invalid/v1 done"),
            "{after_url}"
        );
    }

    #[test]
    fn thought_stream_over_24kib_compacts_quoted_password_and_cookie_without_leaks() {
        let mut long_quoted = new_card();
        long_quoted.append_thought("export PASSWORD=\"");
        let mut pushed_bytes = 0;
        for _ in 0..560 {
            let chunk = "QUOTEDSECRET1234567890, QUOTEDSECRET1234567890 ";
            pushed_bytes += chunk.len();
            long_quoted.append_thought(chunk);
            let live = long_quoted.running();
            assert!(
                !live.contains("QUOTEDSECRET"),
                "long quoted secret leaked: {live}"
            );
        }
        assert!(pushed_bytes > 24 * 1024);
        assert!(
            long_quoted.thought.compactions > 0,
            "quoted secret test MUST trigger ThoughtStream compaction"
        );
        long_quoted.append_thought("\" after_quote");
        let after_quoted = long_quoted.running();
        assert!(after_quoted.contains("after_quote"), "{after_quoted}");
        assert!(!after_quoted.contains("QUOTEDSECRET"), "{after_quoted}");

        let mut long_cookie = new_card();
        long_cookie.append_thought("Cookie: a=1; sid=");
        let mut pushed_bytes = 0;
        for _ in 0..500 {
            let chunk = "COOKIESECRET1234567890; extra=COOKIESECRET1234567890 ";
            pushed_bytes += chunk.len();
            long_cookie.append_thought(chunk);
            let live = long_cookie.running();
            assert!(!live.contains("COOKIESECRET"), "long Cookie leaked: {live}");
        }
        assert!(pushed_bytes > 24 * 1024);
        assert!(
            long_cookie.thought.compactions > 0,
            "Cookie test MUST trigger ThoughtStream compaction"
        );
        long_cookie.append_thought("\nafter_cookie");
        let after_cookie = long_cookie.running();
        assert!(after_cookie.contains("after_cookie"), "{after_cookie}");
        assert!(!after_cookie.contains("COOKIESECRET"), "{after_cookie}");
    }
}
