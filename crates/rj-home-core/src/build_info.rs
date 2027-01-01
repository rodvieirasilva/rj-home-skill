use serde::{Deserialize, Serialize};

/// Compile-time build and release traceability metadata.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuildInfo {
    pub name: String,
    pub version: String,
    pub git_sha: String,
    pub build_timestamp_utc: String,
    pub repository_url: String,
    pub commit_url: String,
}

impl BuildInfo {
    pub fn current(binary_name: &str) -> Self {
        let version = option_env!("RJ_HOME_VERSION")
            .unwrap_or(env!("CARGO_PKG_VERSION"))
            .to_string();
        let git_sha = option_env!("RJ_HOME_GIT_SHA")
            .unwrap_or("unknown")
            .to_string();
        let build_timestamp_utc = option_env!("RJ_HOME_BUILD_TIMESTAMP")
            .unwrap_or("1970-01-01T00:00:00Z")
            .to_string();
        let repository_url = env!("CARGO_PKG_REPOSITORY").to_string();
        let commit_url = if git_sha == "unknown" {
            format!("{repository_url}/releases/tag/v{version}")
        } else {
            format!("{repository_url}/commit/{git_sha}")
        };

        Self {
            name: binary_name.to_string(),
            version,
            git_sha,
            build_timestamp_utc,
            repository_url,
            commit_url,
        }
    }

    pub fn human_line(&self) -> String {
        format!(
            "{} v{} ({} built {}) {}",
            self.name, self.version, self.git_sha, self.build_timestamp_utc, self.commit_url
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_info_populates_fields_and_url() {
        let info = BuildInfo::current("rj-home-server");
        assert_eq!(info.name, "rj-home-server");
        assert_ne!(info.version, "");
        assert!(info.commit_url.starts_with("https://github.com/"));
        assert!(info.human_line().contains("rj-home-server"));
    }
}
