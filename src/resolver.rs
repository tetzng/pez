use crate::config::PluginSource;

use crate::models::PluginRepo;

#[derive(Debug, Clone, PartialEq, serde_derive::Deserialize, serde_derive::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RefKind {
    None,
    Latest,
    Version(String),
    #[serde(rename = "version_with_prereleases")]
    VersionWithPrereleases(String),
    Tag(String),
    Branch(String),
    Commit(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Selection {
    DefaultHead,
    Latest,
    Branch(String),
    Tag(String),
    Commit(String),
    Version(String),
    VersionWithPrereleases(String),
}

pub(crate) fn version_prefix(version: &str) -> Option<(u64, Option<u64>)> {
    let mut parts = version.strip_prefix('v').unwrap_or(version).split('.');
    let number = |part: &str| {
        if part.bytes().all(|b| b.is_ascii_digit()) {
            part.parse::<u64>().ok()
        } else {
            None
        }
    };
    let major = number(parts.next()?)?;
    let minor = match parts.next() {
        Some(part) => Some(number(part)?),
        None => None,
    };
    parts.next().is_none().then_some((major, minor))
}

pub(crate) fn parse_ref_kind(s: &str) -> RefKind {
    if s.eq_ignore_ascii_case("latest") {
        return RefKind::Latest;
    }
    if let Some(rest) = s.strip_prefix("tag:") {
        return RefKind::Tag(rest.to_string());
    }
    if let Some(rest) = s.strip_prefix("branch:") {
        return RefKind::Branch(rest.to_string());
    }
    if let Some(rest) = s.strip_prefix("commit:") {
        return RefKind::Commit(rest.to_string());
    }
    if let Some(rest) = s.strip_prefix("version:") {
        return RefKind::Version(rest.to_string());
    }
    RefKind::Version(s.to_string())
}

pub(crate) fn selection_from_ref_kind(kind: &RefKind) -> Selection {
    match kind {
        RefKind::None => Selection::DefaultHead,
        RefKind::Latest => Selection::Latest,
        RefKind::Version(v) => Selection::Version(v.clone()),
        RefKind::VersionWithPrereleases(v) => Selection::VersionWithPrereleases(v.clone()),
        RefKind::Tag(t) => Selection::Tag(t.clone()),
        RefKind::Branch(b) => Selection::Branch(b.clone()),
        RefKind::Commit(c) => Selection::Commit(c.clone()),
    }
}

pub(crate) fn ref_kind_to_repo_source(repo: &PluginRepo, kind: &RefKind) -> PluginSource {
    match kind {
        RefKind::None => PluginSource::Repo {
            repo: repo.clone(),
            version: None,
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: None,
        },
        RefKind::Latest => PluginSource::Repo {
            repo: repo.clone(),
            version: Some("latest".to_string()),
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: None,
        },
        RefKind::Version(v) | RefKind::VersionWithPrereleases(v) => PluginSource::Repo {
            repo: repo.clone(),
            version: Some(v.clone()),
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: matches!(kind, RefKind::VersionWithPrereleases(_)).then_some(true),
        },
        RefKind::Tag(t) => PluginSource::Repo {
            repo: repo.clone(),
            version: None,
            branch: None,
            tag: Some(t.clone()),
            commit: None,
            include_prereleases: None,
        },
        RefKind::Branch(b) => PluginSource::Repo {
            repo: repo.clone(),
            version: None,
            branch: Some(b.clone()),
            tag: None,
            commit: None,
            include_prereleases: None,
        },
        RefKind::Commit(c) => PluginSource::Repo {
            repo: repo.clone(),
            version: None,
            branch: None,
            tag: None,
            commit: Some(c.clone()),
            include_prereleases: None,
        },
    }
}

pub(crate) fn ref_kind_to_url_source(url: &str, kind: &RefKind) -> PluginSource {
    match kind {
        RefKind::None => PluginSource::Url {
            url: url.to_string(),
            version: None,
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: None,
        },
        RefKind::Latest => PluginSource::Url {
            url: url.to_string(),
            version: Some("latest".to_string()),
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: None,
        },
        RefKind::Version(v) | RefKind::VersionWithPrereleases(v) => PluginSource::Url {
            url: url.to_string(),
            version: Some(v.clone()),
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: matches!(kind, RefKind::VersionWithPrereleases(_)).then_some(true),
        },
        RefKind::Tag(t) => PluginSource::Url {
            url: url.to_string(),
            version: None,
            branch: None,
            tag: Some(t.clone()),
            commit: None,
            include_prereleases: None,
        },
        RefKind::Branch(b) => PluginSource::Url {
            url: url.to_string(),
            version: None,
            branch: Some(b.clone()),
            tag: None,
            commit: None,
            include_prereleases: None,
        },
        RefKind::Commit(c) => PluginSource::Url {
            url: url.to_string(),
            version: None,
            branch: None,
            tag: None,
            commit: Some(c.clone()),
            include_prereleases: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ref_kinds() {
        assert!(matches!(parse_ref_kind("latest"), RefKind::Latest));
        assert!(matches!(parse_ref_kind("tag:v1.0.0"), RefKind::Tag(t) if t=="v1.0.0"));
        assert!(matches!(parse_ref_kind("branch:dev"), RefKind::Branch(b) if b=="dev"));
        assert!(matches!(parse_ref_kind("commit:abc1234"), RefKind::Commit(c) if c=="abc1234"));
        assert!(matches!(parse_ref_kind("version:v3"), RefKind::Version(v) if v=="v3"));
        assert!(matches!(parse_ref_kind("v3"), RefKind::Version(v) if v=="v3"));
    }

    #[test]
    fn maps_to_selection() {
        let sel = selection_from_ref_kind(&RefKind::Latest);
        match sel {
            Selection::Latest => {}
            _ => panic!(),
        }
        let sel = selection_from_ref_kind(&RefKind::Branch("main".into()));
        match sel {
            Selection::Branch(b) => assert_eq!(b, "main"),
            _ => panic!(),
        }
        let sel = selection_from_ref_kind(&RefKind::Tag("v1".into()));
        match sel {
            Selection::Tag(t) => assert_eq!(t, "v1"),
            _ => panic!(),
        }
        let sel = selection_from_ref_kind(&RefKind::Commit("abc".into()));
        match sel {
            Selection::Commit(c) => assert_eq!(c, "abc"),
            _ => panic!(),
        }
        let sel = selection_from_ref_kind(&RefKind::Version("v3".into()));
        match sel {
            Selection::Version(v) => assert_eq!(v, "v3"),
            _ => panic!(),
        }
    }
}
