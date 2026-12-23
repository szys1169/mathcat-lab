//! Remove credential values before a command or query crosses the public boundary.

const HIDDEN: &str = "[REDACTED]";

fn key(name: &str) -> String {
    name.trim_start_matches('-')
        .to_ascii_lowercase()
        .replace('_', "-")
}

fn secret_key(name: &str) -> bool {
    let name = key(name);
    if !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return false;
    }
    name.split('-').any(|part| {
        matches!(
            part,
            "key" | "token" | "password" | "passwd" | "secret" | "credential" | "credentials"
        )
    })
}

fn credential(value: &str) -> bool {
    let value = value.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    [
        "sk-",
        "ghp_",
        "github_pat_",
        "gho_",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "ASIA",
        "eyJ",
    ]
    .iter()
    .any(|prefix| value.starts_with(prefix))
}

fn auth_scheme(value: &str) -> bool {
    ["basic", "bearer", "digest", "negotiate"]
        .iter()
        .any(|known| value.eq_ignore_ascii_case(known))
}

fn authorization(value: &str) -> String {
    let scheme = value.split_whitespace().next().unwrap_or("");
    if auth_scheme(scheme) {
        format!("{scheme} {HIDDEN}")
    } else {
        HIDDEN.into()
    }
}

fn redact_url(value: &str) -> Option<String> {
    let (scheme, rest) = value.split_once("://")?;
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let authority = authority.rsplit_once('@').map_or_else(
        || authority.to_owned(),
        |(_, host)| format!("{HIDDEN}@{host}"),
    );
    let (path, pairs) = tail.split_once('?').unwrap_or((tail, ""));
    let pairs = pairs
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, _)) if secret_key(name) => format!("{name}={HIDDEN}"),
            _ => pair.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("&");
    let tail = if tail.contains('?') {
        format!("{path}?{pairs}")
    } else {
        path.to_owned()
    };
    Some(format!("{scheme}://{authority}{tail}"))
}

fn value_redacted(word: &str) -> Option<String> {
    if let Some((name, _)) = word.split_once('=')
        && (secret_key(name) || matches!(key(name).as_str(), "user" | "proxy-user"))
    {
        return Some(format!("{name}={HIDDEN}"));
    }
    if let Some((name, value)) = word.split_once(':') {
        if matches!(key(name).as_str(), "authorization" | "proxy-authorization")
            && !value.is_empty()
        {
            return Some(format!("{name}: {}", authorization(value)));
        }
        if secret_key(name) && !value.is_empty() {
            return Some(format!("{name}:{HIDDEN}"));
        }
    }
    if let Some(value) = redact_url(word) {
        return (value != word).then_some(value);
    }
    credential(word).then(|| HIDDEN.to_owned())
}

fn sanitized(input: &str, depth: u8) -> Option<String> {
    let mut words = shlex::split(input)?;
    let shell = words.iter().any(|word| {
        matches!(
            word.rsplit('/').next(),
            Some("bash" | "sh" | "zsh" | "dash" | "ksh")
        )
    });
    let mut changed = false;
    let mut hide_next = false;
    let mut authorization_next = false;
    let mut script_next = false;
    for word in &mut words {
        let edited = if std::mem::take(&mut authorization_next) {
            if auth_scheme(word) {
                hide_next = true;
                None
            } else {
                Some(authorization(word))
            }
        } else if std::mem::take(&mut hide_next) {
            Some(HIDDEN.to_owned())
        } else if std::mem::take(&mut script_next) {
            Some(if depth == 0 {
                HIDDEN.to_owned()
            } else {
                command_at_depth(word, depth - 1)
            })
        } else if let Some((name, value)) = word.split_once(':')
            && matches!(key(name).as_str(), "authorization" | "proxy-authorization")
            && (value.trim().is_empty() || auth_scheme(value.trim()))
        {
            authorization_next = value.trim().is_empty();
            hide_next = !authorization_next;
            None
        } else if let Some(value) = value_redacted(word) {
            Some(value)
        } else {
            hide_next = (word.starts_with('-') && secret_key(word))
                || matches!(
                    word.to_ascii_lowercase().as_str(),
                    "-u" | "-p" | "--user" | "--proxy-user" | "bearer"
                )
                || word.strip_suffix([':', '=']).is_some_and(secret_key);
            authorization_next = word.eq_ignore_ascii_case("--authorization");
            script_next = shell && matches!(word.as_str(), "-c" | "-lc" | "-ic");
            None
        };
        if let Some(edited) = edited
            && *word != edited
        {
            changed = true;
            *word = edited;
        }
    }
    if changed {
        shlex::try_join(words.iter().map(String::as_str)).ok()
    } else {
        Some(input.to_owned())
    }
}

fn command_at_depth(input: &str, depth: u8) -> String {
    sanitized(input, depth).unwrap_or_else(|| {
        let mut parts = shlex::Shlex::new(input);
        let decoded = parts.next();
        let executable = decoded
            .as_deref()
            .and_then(|word| word.rsplit(['/', '\\']).next())
            .filter(|word| {
                !credential(word)
                    && word
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            .unwrap_or("command");
        let count = parts.by_ref().count() + usize::from(decoded.is_some() && parts.had_error);
        format!("{executable} [{count} arguments hidden]")
    })
}

pub(super) fn command(input: &str) -> String {
    command_at_depth(input, 3)
}

pub(super) fn query(input: &str) -> String {
    sanitized(input, 0).unwrap_or_else(|| HIDDEN.to_owned())
}

/// Redact credential values in free-form text without shell tokenization.
///
/// Prose is split on whitespace only and each word is edited in place, so apostrophes,
/// quotes, wording and word order survive. Reusing `query` here would fail on prose
/// apostrophes and replace the whole sentence.
pub(super) fn text(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut hide_next = false;
    let mut authorization_next = false;
    for piece in input.split_inclusive(char::is_whitespace) {
        let end = piece.trim_end_matches(char::is_whitespace).len();
        let (word, whitespace) = (&piece[..end], &piece[end..]);
        if word.is_empty() {
            output.push_str(whitespace);
            continue;
        }
        let edited = if std::mem::take(&mut authorization_next) {
            if auth_scheme(word) {
                hide_next = true;
                None
            } else {
                Some(authorization(word))
            }
        } else if std::mem::take(&mut hide_next) {
            Some(HIDDEN.to_owned())
        } else if let Some((name, value)) = word.split_once(':')
            && matches!(key(name).as_str(), "authorization" | "proxy-authorization")
        {
            if value.trim().is_empty() || auth_scheme(value.trim()) {
                authorization_next = value.trim().is_empty();
                hide_next = !authorization_next;
                None
            } else {
                Some(format!("{name}: {}", authorization(value)))
            }
        } else {
            let edited = value_redacted(word);
            if edited.is_none() {
                hide_next = word.eq_ignore_ascii_case("bearer")
                    || word.strip_suffix([':', '=']).is_some_and(secret_key);
            }
            edited
        };
        output.push_str(edited.as_deref().unwrap_or(word));
        output.push_str(whitespace);
    }
    output
}
