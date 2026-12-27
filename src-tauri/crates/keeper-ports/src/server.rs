//! The agents server's address, `agents.server_url` (AD-418, D-4).
//!
//! keeper ships no address: the person types the base URL of the server they
//! run, and the databases it serves are discovered from it (`GET /databases`),
//! never typed. This is the grammar of that one setting, so the setter, the
//! egress row, the replica paths and the requests read it the same way: blank
//! is "no server"; anything else is an `http://` or `https://` address with a
//! host, no user name or password, no query and no fragment. A path is kept —
//! a server behind a reverse proxy lives under one — without its trailing
//! slash, so `<base>/databases` and `<base>/<database>` are plain joins.

/// A server address keeper will contact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerUrl {
    /// Normalised: no trailing slash, no query, no fragment, no userinfo.
    base: String,
    /// `host` or `host:port`, as the egress row shows it.
    host: String,
}

impl ServerUrl {
    /// Read the setting as typed. Blank (or only whitespace) is `Ok(None)`,
    /// "no server"; anything else that is not exactly a server address is
    /// refused with the sentence Settings shows beside the field.
    pub fn parse(raw: &str) -> Result<Option<ServerUrl>, ServerRefusal> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if !trimmed.contains("://") {
            return Err(ServerRefusal::NoScheme);
        }
        let url = url::Url::parse(trimmed).map_err(|_| ServerRefusal::NotAnAddress)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(ServerRefusal::Scheme {
                scheme: url.scheme().to_owned(),
            });
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ServerRefusal::Credentials);
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(ServerRefusal::QueryOrFragment);
        }
        let Some(host) = url_host(url.as_str()) else {
            return Err(ServerRefusal::NotAnAddress);
        };
        let base = url.as_str().trim_end_matches('/').to_owned();
        Ok(Some(ServerUrl { base, host }))
    }

    /// The base URL, as stored.
    pub fn as_str(&self) -> &str {
        &self.base
    }

    /// Whether a setup link may name this server ([`Self::parse`] takes more: what a
    /// person types is their own word). A link may be anybody's, and this device
    /// signs in there, so the way has to be encrypted: `https`, or plain `http`
    /// within this device or to a tailnet, whose line is encrypted already.
    pub fn may_come_by_link(&self) -> bool {
        let Ok(url) = url::Url::parse(&self.base) else {
            return false;
        };
        if url.scheme() == "https" {
            return true;
        }
        match url.host() {
            Some(url::Host::Ipv4(ip)) => {
                let [a, b, ..] = ip.octets();
                ip.is_loopback() || (a == 100 && (64..128).contains(&b))
            }
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(name)) => {
                let name = name.trim_end_matches('.');
                name == "localhost" || name.ends_with(".ts.net")
            }
            None => false,
        }
    }

    /// `host` or `host:port` — the egress row, never a path.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// A root route of the server (`/databases`, `/pair/redeem`, …).
    pub fn route(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// The mount of one database: its syncular base URL.
    pub fn mount(&self, database: &str) -> String {
        format!("{}/{database}", self.base)
    }

    /// The directory name of this server's replicas: its host, for a person
    /// looking at the disk, then 16 bytes of the SHA-256 of the whole
    /// normalised base URL, so two servers that differ anywhere — scheme,
    /// port, a path's case or its separators — never share a directory.
    pub fn dir_name(&self) -> String {
        use sha2::Digest;
        let host: String = self
            .host
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let digest = sha2::Sha256::digest(self.base.as_bytes());
        format!("{host}-{}", hex::encode(&digest[..16]))
    }
}

/// The host and port a URL server is reached at — what an egress row and an
/// approval name, never its path or a credential.
pub fn url_host(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Why a typed address is not one keeper will contact. The `Display` text is
/// the sentence Settings shows beside the field.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServerRefusal {
    /// No `scheme://` in front — most often a bare host.
    #[error("A server address starts with https:// or http://, as in https://agents.example.org.")]
    NoScheme,
    /// Not a URL with a host.
    #[error("That is not a web address. A server address looks like https://agents.example.org.")]
    NotAnAddress,
    /// A scheme other than `http` or `https`.
    #[error(
        "keeper reaches your agents server over https:// or http://, and this address starts \
         with {scheme}://."
    )]
    Scheme {
        /// The scheme the address carried.
        scheme: String,
    },
    /// A user name or password in the address.
    #[error(
        "A server address carries no user name or password: this device signs in with the \
         code from one of your other devices."
    )]
    Credentials,
    /// A `?query` or `#fragment`.
    #[error(
        "Give the server's address alone, with nothing after a ? or #: keeper finds your \
         databases from it."
    )]
    QueryOrFragment,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_is_no_server_and_an_address_is_normalised() {
        assert_eq!(ServerUrl::parse("  "), Ok(None));
        let server = ServerUrl::parse(" https://Agents.Example.org/ ")
            .expect("parses")
            .expect("an address");
        assert_eq!(server.as_str(), "https://agents.example.org");
        assert_eq!(server.host(), "agents.example.org");
        assert_eq!(
            server.route("/databases"),
            "https://agents.example.org/databases"
        );
        assert_eq!(server.mount("alpha"), "https://agents.example.org/alpha");

        let proxied = ServerUrl::parse("http://100.64.0.7:8790/hq/")
            .expect("parses")
            .expect("an address");
        assert_eq!(proxied.as_str(), "http://100.64.0.7:8790/hq");
        assert_eq!(proxied.host(), "100.64.0.7:8790");
        assert_eq!(proxied.mount("n"), "http://100.64.0.7:8790/hq/n");
        assert!(proxied.dir_name().starts_with("100.64.0.7_8790-"));
    }

    #[test]
    fn a_link_names_a_server_only_where_the_way_there_is_encrypted() {
        let may = |raw: &str| {
            let server = ServerUrl::parse(raw).expect("parses").expect("an address");
            server.may_come_by_link()
        };
        for yes in [
            "https://agents.example.org",
            "https://192.168.1.5:8443/hq",
            "http://127.0.0.1:8790",
            "http://localhost:8790",
            "http://[::1]:8790",
            "http://100.64.0.7:8790/hq",
            "http://100.127.255.254",
            "http://Box.tail1234.ts.net:8790",
            "http://box.tail1234.ts.net.",
        ] {
            assert!(may(yes), "{yes}");
        }
        for no in [
            "http://agents.example.org",
            "http://192.168.1.5:8790",
            "http://100.63.255.255",
            "http://100.128.0.1",
            "http://ts.net",
            "http://box.ts.net.example.org",
            "http://notts.net",
            "http://localhost.example.org",
        ] {
            assert!(!may(no), "{no}");
        }
    }

    #[test]
    fn each_refusal_has_its_own_sentence() {
        let cases = [
            ("agents.example.org", ServerRefusal::NoScheme),
            ("https://", ServerRefusal::NotAnAddress),
            (
                "wss://agents.example.org",
                ServerRefusal::Scheme {
                    scheme: "wss".to_owned(),
                },
            ),
            (
                "https://me:pw@agents.example.org",
                ServerRefusal::Credentials,
            ),
            ("https://me@agents.example.org", ServerRefusal::Credentials),
            (
                "https://agents.example.org/?t=1",
                ServerRefusal::QueryOrFragment,
            ),
            (
                "https://agents.example.org/#x",
                ServerRefusal::QueryOrFragment,
            ),
        ];
        for (raw, refusal) in cases {
            assert_eq!(ServerUrl::parse(raw), Err(refusal), "{raw}");
        }
        let sentences: std::collections::BTreeSet<String> = [
            ServerRefusal::NoScheme,
            ServerRefusal::NotAnAddress,
            ServerRefusal::Scheme {
                scheme: "ftp".to_owned(),
            },
            ServerRefusal::Credentials,
            ServerRefusal::QueryOrFragment,
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(sentences.len(), 5);
    }

    #[test]
    fn servers_that_differ_anywhere_never_share_a_directory() {
        let dir = |raw: &str| {
            ServerUrl::parse(raw)
                .expect("parses")
                .expect("an address")
                .dir_name()
        };
        let all = [
            "https://a.example.org",
            "http://a.example.org",
            "https://a.example.org:8443",
            "https://a.example.org/x",
            "https://a.example.org/y",
            "https://a.example.org/a/b",
            "https://a.example.org/a_b",
            "https://a.example.org/A",
            "https://a.example.org/a",
            "http://local",
        ];
        let names: std::collections::BTreeSet<String> = all.iter().map(|raw| dir(raw)).collect();
        assert_eq!(names.len(), all.len(), "{names:?}");
        for name in &names {
            assert!(!name.contains('/') && !name.starts_with('.'), "{name}");
        }
        // The same server, however it was typed, is one directory.
        assert_eq!(dir("https://A.example.org/"), dir("https://a.example.org"));
    }
}
