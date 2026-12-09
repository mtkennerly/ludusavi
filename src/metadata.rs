use crate::prelude::{Security, get_reqwest_blocking_client, get_reqwest_client};

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Release {
    pub version: semver::Version,
    pub url: String,
}

impl Release {
    const URL: &'static str = "https://api.github.com/repos/mtkennerly/ludusavi/releases/latest";

    fn parse_response(status: reqwest::StatusCode, bytes: &[u8]) -> Result<Self, crate::prelude::AnyError> {
        #[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
        struct Response {
            html_url: String,
            tag_name: String,
        }

        match status {
            reqwest::StatusCode::OK => {
                let raw = std::str::from_utf8(bytes)?;
                let parsed = serde_json::from_str::<Response>(raw)?;

                Ok(Self {
                    version: semver::Version::parse(parsed.tag_name.trim_start_matches('v'))?,
                    url: parsed.html_url,
                })
            }
            code => Err(format!("status code: {code:?}").into()),
        }
    }

    pub async fn fetch(security: Security) -> Result<Self, crate::prelude::AnyError> {
        let req = get_reqwest_client(security)
            .get(Self::URL)
            .header(reqwest::header::USER_AGENT, &*crate::prelude::USER_AGENT);
        let res = req.send().await?;
        let status = res.status();
        let bytes = res.bytes().await?;
        Self::parse_response(status, &bytes)
    }

    pub fn fetch_sync(security: Security) -> Result<Self, crate::prelude::AnyError> {
        let req = get_reqwest_blocking_client(security)
            .get(Self::URL)
            .header(reqwest::header::USER_AGENT, &*crate::prelude::USER_AGENT);
        let res = req.send()?;
        let status = res.status();
        let bytes = res.bytes()?;
        Self::parse_response(status, &bytes)
    }

    pub fn is_update(&self) -> bool {
        if let Ok(current) = semver::Version::parse(*crate::prelude::VERSION) {
            self.version > current
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn parse_response_handles_valid_tags_extra_fields_and_errors() {
        let with_v = br#"{"tag_name":"v1.2.3","html_url":"https://example.com/v1.2.3","draft":false}"#;
        assert_eq!(
            Release {
                version: semver::Version::new(1, 2, 3),
                url: "https://example.com/v1.2.3".to_string(),
            },
            Release::parse_response(reqwest::StatusCode::OK, with_v).unwrap(),
        );

        let without_v = br#"{"tag_name":"2.0.0-beta.1","html_url":"https://example.com/beta"}"#;
        assert_eq!(
            Release {
                version: semver::Version::parse("2.0.0-beta.1").unwrap(),
                url: "https://example.com/beta".to_string(),
            },
            Release::parse_response(reqwest::StatusCode::OK, without_v).unwrap(),
        );

        // Invalid semver, malformed JSON, missing fields, invalid UTF-8, and non-200 status.
        assert!(
            Release::parse_response(
                reqwest::StatusCode::OK,
                br#"{"tag_name":"not-semver","html_url":"https://example.com"}"#,
            )
            .is_err()
        );
        assert!(Release::parse_response(reqwest::StatusCode::OK, b"{bad").is_err());
        assert!(Release::parse_response(reqwest::StatusCode::OK, br#"{"tag_name":"v1.0.0"}"#).is_err());
        assert!(Release::parse_response(reqwest::StatusCode::OK, &[0xff, 0xfe]).is_err());

        let err = Release::parse_response(reqwest::StatusCode::FORBIDDEN, b"rate limited").unwrap_err();
        assert!(err.to_string().contains("403"));
    }

    #[test]
    fn is_update_compares_against_current_version() {
        let current = semver::Version::parse(*crate::prelude::VERSION).unwrap();

        let newer = Release {
            version: semver::Version::new(current.major, current.minor, current.patch + 1),
            url: String::new(),
        };
        assert!(newer.is_update());

        let same = Release {
            version: current.clone(),
            url: String::new(),
        };
        assert!(!same.is_update());

        let older = Release {
            version: semver::Version::new(0, 0, 1),
            url: String::new(),
        };
        assert!(!older.is_update());

        let prerelease_same = Release {
            version: semver::Version::parse(&format!(
                "{}.{}.{}-alpha.1",
                current.major, current.minor, current.patch
            ))
            .unwrap(),
            url: String::new(),
        };
        assert!(!prerelease_same.is_update());

        let prerelease_newer = Release {
            version: semver::Version::parse(&format!("{}.0.0-alpha.1", current.major + 1)).unwrap(),
            url: String::new(),
        };
        assert!(prerelease_newer.is_update());
    }
}
