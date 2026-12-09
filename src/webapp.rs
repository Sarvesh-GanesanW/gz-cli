//! Reads the settings the Groundzero web app ships in its JavaScript bundle:
//! the Cognito pool and the API gateway for each backend. gz uses the exact
//! same values, so no per-environment setup is needed — every site works from
//! its URL alone. Sites built with Amplify Gen1 ship `aws-exports`; sites built
//! with Gen2 ship `amplify_outputs` (embedded as JSON).

use anyhow::{bail, Context, Result};
use std::collections::HashMap;

use crate::cognito::PoolConfig;

#[derive(Debug, Clone)]
pub struct WebConfig {
    pub pool: PoolConfig,
    /// gz service key → gateway base URL.
    pub gateways: HashMap<String, String>,
}

/// gz's service key for a web app API name, in any letter case. Gen2
/// renamed some Gen1 APIs (the web app's own alias table is
/// `src/utils/amplifyRestApi.js`); both spellings map to the same key, so
/// commands, and names typed for `gz request`, work on either kind of site.
pub(crate) fn service_key(api_name: &str) -> String {
    let lowered = api_name.to_ascii_lowercase();
    let key = match lowered.as_str() {
        "datasource" => "data",
        "etlprojects" | "projects" => "etlprojects",
        "permissions" | "access" => "permissions",
        "adminqueries" | "identity" => "adminqueries",
        _ => return lowered,
    };
    key.to_string()
}

pub async fn discover(http: &reqwest::Client, web_url: &str) -> Result<WebConfig> {
    let base = web_url.trim_end_matches('/');
    let index = fetch_text(http, &format!("{base}/")).await?;
    let scripts = script_urls(&index, base);
    if scripts.is_empty() {
        bail!("no app bundle found at {base}");
    }
    for url in scripts {
        let bundle = fetch_text(http, &url).await?;
        if let Some(config) = parse_bundle(&bundle) {
            return Ok(config);
        }
    }
    bail!("sign-in settings not found in the web app at {base}")
}

fn script_urls(index_html: &str, base: &str) -> Vec<String> {
    index_html
        .split("src=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .filter(|s| s.ends_with(".js") && s.contains("/static/js/"))
        .map(|s| {
            if s.starts_with("http") {
                s.to_string()
            } else {
                format!("{base}/{}", s.trim_start_matches('/'))
            }
        })
        .collect()
}

fn parse_bundle(bundle: &str) -> Option<WebConfig> {
    parse_gen1(bundle).or_else(|| parse_gen2(bundle))
}

/// Gen1 `aws-exports`: flat `aws_user_pools_*` keys and an
/// `aws_cloud_logic_custom` list of `{name, endpoint}`.
fn parse_gen1(bundle: &str) -> Option<WebConfig> {
    let pool = PoolConfig {
        pool_id: string_value(bundle, "aws_user_pools_id")?,
        client_id: string_value(bundle, "aws_user_pools_web_client_id")?,
    };
    Some(WebConfig {
        pool,
        gateways: gen1_gateways(bundle),
    })
}

/// Gen2 `amplify_outputs`: `auth.user_pool_id`, `auth.user_pool_client_id`
/// and `custom.API.REST.<name>.endpoint`. The Amplify library in the same
/// bundle also mentions the Gen1 keys, but only as variables, never with a
/// quoted value, so it cannot be mistaken for a Gen1 site.
fn parse_gen2(bundle: &str) -> Option<WebConfig> {
    let pool = PoolConfig {
        pool_id: string_value(bundle, "user_pool_id")?,
        client_id: string_value(bundle, "user_pool_client_id")?,
    };
    Some(WebConfig {
        pool,
        gateways: gen2_gateways(bundle),
    })
}

async fn fetch_text(http: &reqwest::Client, url: &str) -> Result<String> {
    let response = http
        .get(url)
        .send()
        .await
        .with_context(|| format!("cannot reach {url}"))?;
    if !response.status().is_success() {
        bail!("GET {url} → HTTP {}", response.status());
    }
    response.text().await.context("cannot read response")
}

/// Finds `key: "value"` in the bundle: minified (`key:"value"`), JSON
/// (`"key":"value"`) or a development build (`key: 'value'`).
fn string_value(source: &str, key: &str) -> Option<String> {
    let pattern = format!(
        r#"(?:^|[^A-Za-z0-9_$])["']?{}["']?\s*:\s*(?:"([^"]*)"|'([^']*)')"#,
        regex::escape(key)
    );
    let found = regex::Regex::new(&pattern).ok()?.captures(source)?;
    let value = found.get(1).or_else(|| found.get(2))?.as_str();
    (!value.is_empty()).then(|| value.to_string())
}

/// Entries of `aws_cloud_logic_custom: [{name:"…", endpoint:"…"}, …]`.
fn gen1_gateways(bundle: &str) -> HashMap<String, String> {
    let Some(start) = bundle.find("aws_cloud_logic_custom") else {
        return HashMap::new();
    };
    let list = &bundle[start..];
    let list = &list[..list.find(']').unwrap_or(list.len())];
    list.split('{')
        .skip(1)
        .filter_map(|entry| {
            let name = string_value(entry, "name")?;
            let endpoint = string_value(entry, "endpoint")?;
            Some((
                service_key(&name),
                endpoint.trim_end_matches('/').to_string(),
            ))
        })
        .collect()
}

/// Entries of `"REST": {"<name>": {"endpoint": "…", "region": "…"}, …}`.
/// Library code can also have a `REST` object (request options, without
/// endpoints), so the first one that lists any endpoint is the site's.
fn gen2_gateways(bundle: &str) -> HashMap<String, String> {
    let Ok(entry) = regex::Regex::new(r#"["']?([A-Za-z0-9_$]+)["']?\s*:\s*\{([^{}]*)\}"#) else {
        return HashMap::new();
    };
    objects_named(bundle, "REST")
        .map(|rest| {
            entry
                .captures_iter(rest)
                .filter_map(|found| {
                    let endpoint = string_value(&found[2], "endpoint")?;
                    Some((
                        service_key(&found[1]),
                        endpoint.trim_end_matches('/').to_string(),
                    ))
                })
                .collect::<HashMap<_, _>>()
        })
        .find(|gateways| !gateways.is_empty())
        .unwrap_or_default()
}

/// Every `{…}` value of `key` in the source, braces balanced.
fn objects_named<'a>(source: &'a str, key: &str) -> impl Iterator<Item = &'a str> + 'a {
    let pattern = format!(
        r#"(?:^|[^A-Za-z0-9_$])["']?{}["']?\s*:\s*\{{"#,
        regex::escape(key)
    );
    let starts: Vec<usize> = regex::Regex::new(&pattern)
        .map(|found| found.find_iter(source).map(|m| m.end() - 1).collect())
        .unwrap_or_default();
    starts
        .into_iter()
        .filter_map(move |start| balanced_object(&source[start..]))
}

/// The object that `source` starts with (`source` begins at its `{`).
fn balanced_object(source: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (offset, ch) in source.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&source[..=offset]);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUNDLE: &str = r#"var e={aws_project_region:"ap-south-1",aws_user_pools_id:"ap-south-1_Ab1",aws_user_pools_web_client_id:"cid42",aws_cloud_logic_custom:[{name:"admin",endpoint:"https://a.example/stage",region:"ap-south-1"},{name:"dataSource",endpoint:"https://d.example/stage/",region:"ap-south-1"},{name:"etlProjects",endpoint:"https://p.example/stage",region:"ap-south-1"}],aws_appsync:{name:"x"}}"#;

    #[test]
    fn reads_pool_and_gateways_from_minified_bundle() {
        let config = parse_bundle(BUNDLE).unwrap();
        assert_eq!(config.pool.pool_id, "ap-south-1_Ab1");
        assert_eq!(config.pool.client_id, "cid42");
        assert_eq!(config.gateways.len(), 3);
        assert_eq!(config.gateways["admin"], "https://a.example/stage");
        assert_eq!(config.gateways["data"], "https://d.example/stage");
        assert_eq!(config.gateways["etlprojects"], "https://p.example/stage");
    }

    #[test]
    fn finds_app_scripts() {
        let html = r#"<script defer src="/static/js/main.abc.js"></script><script src="https://cdn.x/y.js"></script>"#;
        assert_eq!(
            script_urls(html, "https://site.test"),
            vec!["https://site.test/static/js/main.abc.js"]
        );
    }

    #[test]
    fn reads_a_development_build_with_spaces_and_single_quotes() {
        // What the React dev server serves: unminified, single quotes, and
        // later reads of the same key that must not be taken for its value.
        let bundle = r#"const awsmobile = {
  aws_project_region: 'ap-south-1',
  aws_user_pools_id: 'ap-south-1_Dev1',
  aws_user_pools_web_client_id: 'devclient7',
  aws_cloud_logic_custom: [{
    name: 'admin',
    endpoint: 'https://a.example/dev/',
    region: 'ap-south-1'
  }, {
    "name": "etlProjects",
    "endpoint": "https://p.example/dev"
  }]
};
if (config['aws_user_pools_id']) { use(config['aws_user_pools_web_client_id']); }"#;
        let config = parse_bundle(bundle).unwrap();
        assert_eq!(config.pool.pool_id, "ap-south-1_Dev1");
        assert_eq!(config.pool.client_id, "devclient7");
        assert_eq!(config.gateways["admin"], "https://a.example/dev");
        assert_eq!(config.gateways["etlprojects"], "https://p.example/dev");
    }

    #[test]
    fn a_key_inside_a_longer_name_is_not_matched() {
        let bundle = r#"x_aws_user_pools_id:"wrong",aws_user_pools_id:"right""#;
        assert_eq!(
            string_value(bundle, "aws_user_pools_id").as_deref(),
            Some("right")
        );
    }

    #[test]
    fn bundle_without_pool_is_rejected() {
        assert!(parse_bundle("var e={}").is_none());
    }

    /// The shape of a Gen2 site's bundle: the Amplify library's own Gen1 keys
    /// (as variables), a `REST` options object without endpoints, then the
    /// embedded `amplify_outputs`.
    const GEN2_BUNDLE: &str = r#"const{aws_user_pools_id:k,aws_user_pools_web_client_id:_,aws_cloud_logic_custom:N}=e;var o={REST:{headers:async()=>({})}};const S=JSON.parse('{"auth":{"user_pool_id":"ap-south-1_Gen2","aws_region":"ap-south-1","user_pool_client_id":"gen2client","mfa_methods":["TOTP"],"groups":[{"Admin":{"precedence":0}}]},"storage":{"buckets":[{"name":"content","bucket_name":"b"}]},"version":"1.5","custom":{"API":{"REST":{"admin":{"endpoint":"https://a.example/stage/","region":"ap-south-1"},"Identity":{"endpoint":"https://i.example/stage","region":"ap-south-1"},"dataSource":{"endpoint":"https://d.example/stage","region":"ap-south-1"},"projects":{"region":"ap-south-1","endpoint":"https://p.example/stage"},"access":{"endpoint":"https://acc.example/stage","region":"ap-south-1"},"sockets":{"endpoint":"https://s.example/stage","region":"ap-south-1"}}}}}')"#;

    #[test]
    fn reads_pool_and_gateways_from_a_gen2_bundle() {
        let config = parse_bundle(GEN2_BUNDLE).unwrap();
        assert_eq!(config.pool.pool_id, "ap-south-1_Gen2");
        assert_eq!(config.pool.client_id, "gen2client");
        let keys: std::collections::BTreeSet<&str> =
            config.gateways.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "admin",
                "adminqueries",
                "data",
                "etlprojects",
                "permissions",
                "sockets"
            ]
            .into()
        );
        assert_eq!(config.gateways["admin"], "https://a.example/stage");
        assert_eq!(config.gateways["etlprojects"], "https://p.example/stage");
        assert_eq!(config.gateways["permissions"], "https://acc.example/stage");
        assert_eq!(config.gateways["adminqueries"], "https://i.example/stage");
    }

    #[test]
    fn gen2_names_map_to_the_same_keys_as_gen1_names() {
        for (gen1, gen2) in [
            ("etlProjects", "projects"),
            ("permissions", "access"),
            ("AdminQueries", "Identity"),
        ] {
            assert_eq!(service_key(gen1), service_key(gen2));
        }
    }
}
