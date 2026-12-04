use tauri::Url;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Site {
    LinuxDo,
    Juejin,
    V2ex,
    NodeSeek,
    SegmentFault,
    Custom(u64),
}

struct SiteInfo {
    label: &'static str,
    persist_key: &'static str,
    domain: &'static str,
    title: &'static str,
    url: &'static str,
}

impl Site {
    pub(super) fn all() -> [Self; 5] {
        [
            Self::LinuxDo,
            Self::Juejin,
            Self::V2ex,
            Self::NodeSeek,
            Self::SegmentFault,
        ]
    }

    fn info(self) -> SiteInfo {
        match self {
            Self::LinuxDo => SiteInfo {
                label: "main",
                persist_key: "linuxdo",
                domain: "linux.do",
                title: "LinuxDo",
                url: "https://linux.do/",
            },
            Self::Juejin => SiteInfo {
                label: "juejin",
                persist_key: "juejin",
                domain: "juejin.cn",
                title: "稀土掘金",
                url: "https://juejin.cn/",
            },
            Self::V2ex => SiteInfo {
                label: "v2ex",
                persist_key: "v2ex",
                domain: "v2ex.com",
                title: "V2EX",
                url: "https://v2ex.com/",
            },
            Self::NodeSeek => SiteInfo {
                label: "nodeseek",
                persist_key: "nodeseek",
                domain: "nodeseek.com",
                title: "NodeSeek",
                url: "https://www.nodeseek.com/",
            },
            Self::Custom(_) => unreachable!("custom site metadata is stored in settings"),
            Self::SegmentFault => SiteInfo {
                label: "segmentfault",
                persist_key: "segmentfault",
                domain: "segmentfault.com",
                title: "思否",
                url: "https://segmentfault.com/",
            },
        }
    }

    pub(super) fn label(self) -> String {
        match self {
            Self::Custom(id) => format!("custom-{id}"),
            _ => self.info().label.to_owned(),
        }
    }

    pub(super) fn title(self) -> &'static str {
        self.info().title
    }

    pub(super) fn home_url(self) -> &'static str {
        self.info().url
    }

    pub(super) fn origins(self) -> [String; 2] {
        let domain = self.info().domain;
        [format!("https://{domain}"), format!("https://www.{domain}")]
    }

    /// Keep the keys used by existing settings.json files.
    pub(super) fn persist_key(self) -> String {
        match self {
            Self::Custom(_) => self.label(),
            _ => self.info().persist_key.to_owned(),
        }
    }

    pub(super) fn from_persisted(key: &str) -> Option<Self> {
        if let Some(id) = key.strip_prefix("custom-").and_then(|id| id.parse().ok()) {
            let site = Self::Custom(id);
            return (site.label() == key).then_some(site);
        }
        Self::all()
            .into_iter()
            .find(|site| site.persist_key() == key)
    }

    pub(super) fn from_label(label: &str) -> Option<Self> {
        if let Some(id) = label.strip_prefix("custom-").and_then(|id| id.parse().ok()) {
            let site = Self::Custom(id);
            return (site.label() == label).then_some(site);
        }
        Self::all().into_iter().find(|site| site.label() == label)
    }
}

pub(super) fn site_for_url(url: &Url) -> Option<Site> {
    if url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?;
    let domain = host.strip_prefix("www.").unwrap_or(host);
    Site::all()
        .into_iter()
        .find(|site| site.info().domain == domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_capability_matches_the_site_catalog() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/site-toolbar.json")).unwrap();
        let sorted = |value: &serde_json::Value| {
            let mut values: Vec<_> = serde_json::from_value::<Vec<String>>(value.clone()).unwrap();
            values.sort();
            values
        };
        let sites = Site::all();
        let mut labels = sites.map(Site::label);
        labels.sort();
        assert_eq!(sorted(&capability["windows"]), labels);
        let mut urls: Vec<_> = sites
            .into_iter()
            .flat_map(Site::origins)
            .map(|origin| format!("{origin}/*"))
            .collect();
        urls.sort();
        assert_eq!(sorted(&capability["remote"]["urls"]), urls);
        for site in sites {
            let home: Url = site.home_url().parse().unwrap();
            assert_eq!(site_for_url(&home), Some(site));
            assert!(site
                .origins()
                .contains(&home.origin().ascii_serialization()));
        }
    }
}
