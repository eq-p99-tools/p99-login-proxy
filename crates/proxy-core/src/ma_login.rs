//! Bind a clicked roster row to the proxy's current routing state. A row is
//! never permission to supply an arbitrary login name, endpoint or password.

use serde::Deserialize;
use serde_json::Value;

use crate::{sso_report_servers, CredentialDecision, CredentialRouter};

pub const BLUE: &str = "Project 1999: Blue (Velious, PvE)";
pub const GREEN: &str = "Project 1999: Green (Velious, PvE)";

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LoginTarget {
    SsoAccount {
        backend: String,
        account: String,
    },
    SsoCharacter {
        backend: String,
        account: String,
        character: String,
    },
    LocalAccount {
        account: String,
    },
    LocalCharacter {
        account: String,
        character: String,
        server: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginPlan {
    /// The login name to send through this proxy. Never a password.
    pub login: String,
    // Keep the resolved local identity inside the proxy. Plan equality
    // must detect a reassigned alias while the client is starting.
    pub local_username: Option<String>,
    /// None means the caller must ask which world to use.
    pub server: Option<&'static str>,
    pub character: Option<String>,
}

const STALE: &str = "This row has changed. Refresh the roster and try again.";
const ROUTE: &str = "The proxy cannot log in with this account. Check your proxy settings.";

fn world(server: &str) -> Option<&'static str> {
    let server = server.trim();
    if [BLUE, "Blue", "project1999"]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(server))
    {
        Some(BLUE)
    } else if [GREEN, "Green", "P1999Green"]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(server))
    {
        Some(GREEN)
    } else {
        None
    }
}

fn valid_name(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

fn sso(
    router: &CredentialRouter<'_>,
    backend: &str,
    row_backend: &str,
    account: &str,
    character: Option<&str>,
) -> Result<LoginPlan, &'static str> {
    if backend.is_empty() || backend != row_backend {
        return Err(STALE);
    }
    if !router.has_token {
        return Err("Connect to SSO before launching this account.");
    }

    // The backend resolves a real account name before a character, alias
    // or tag (docs/backend-protocol.md §7). Use the account key in both
    // cases. The cache's flat set includes aliases and is not sufficient.
    let tree = router.cached_names.account_tree.as_object().ok_or(STALE)?;
    let entry = tree.get(account).and_then(Value::as_object).ok_or(STALE)?;
    let key = account.to_lowercase();
    if tree
        .keys()
        .any(|other| other != account && other.to_lowercase() == key)
    {
        return Err("More than one SSO account has this name.");
    }
    if let Some(name) = character {
        let chars = entry
            .get("characters")
            .and_then(Value::as_object)
            .ok_or(STALE)?;
        if !chars.contains_key(name) {
            return Err(STALE);
        }
    }
    if !matches!(
        router.decide(account, "", None),
        CredentialDecision::SsoAuth { .. }
    ) {
        return Err("This SSO account is shadowed by a local login or excluded from SSO.");
    }

    Ok(LoginPlan {
        login: account.to_owned(),
        local_username: None,
        server: match sso_report_servers(backend) {
            [name] => world(name),
            _ => None,
        },
        character: character.map(str::to_owned),
    })
}

/// Resolve against the active proxy supervisor immediately before launch.
/// The router must use the same live SSO cache and local stores as login.
pub fn resolve(
    target: &LoginTarget,
    backend: &str,
    router: &CredentialRouter<'_>,
) -> Result<LoginPlan, &'static str> {
    if router.proxy_only {
        return Err(ROUTE);
    }
    let plan = match target {
        LoginTarget::SsoAccount {
            backend: source,
            account,
        } => sso(router, backend, source, account, None)?,
        LoginTarget::SsoCharacter {
            backend: source,
            account,
            character,
        } => sso(router, backend, source, account, Some(character))?,
        LoginTarget::LocalAccount { account } => {
            // A displayed username may also be someone else's alias.
            if !router.accounts.contains_alias(account)
                || !matches!(router.decide(account, "", None),
                    CredentialDecision::LocalRewrite { username, .. } if username == *account)
            {
                return Err(ROUTE);
            }
            LoginPlan {
                login: account.clone(),
                local_username: Some(account.clone()),
                server: None,
                character: None,
            }
        }
        LoginTarget::LocalCharacter {
            account,
            character,
            server,
        } => {
            let row = router.characters.find(character, server).ok_or(STALE)?;
            if row.name != *character || row.account_alias != *account || row.server != *server {
                return Err(STALE);
            }
            // Character names need not be unique across worlds. Resolve
            // the exact local row and send its account alias instead.
            if !router.accounts.contains_alias(account) {
                return Err(ROUTE);
            }
            let CredentialDecision::LocalRewrite { username, .. } =
                router.decide(account, "", None)
            else {
                return Err(ROUTE);
            };
            LoginPlan {
                login: row.account_alias.clone(),
                local_username: Some(username),
                server: world(&row.server),
                character: Some(row.name.clone()),
            }
        }
    };
    if !valid_name(&plan.login) || plan.character.as_deref().is_some_and(|c| !valid_name(c)) {
        return Err("The account or character name is invalid.");
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{accounts::LocalAccountStore, characters::LocalCharacterStore, AccountCache};
    use serde_json::json;
    use std::collections::HashSet;

    #[derive(Default)]
    struct Roster {
        cache: AccountCache,
        accounts: LocalAccountStore,
        characters: LocalCharacterStore,
        skip: HashSet<String>,
    }

    impl Roster {
        fn router(&self) -> CredentialRouter<'_> {
            CredentialRouter {
                proxy_only: false,
                skip_sso_accounts: &self.skip,
                has_token: true,
                accounts: &self.accounts,
                characters: &self.characters,
                cached_names: &self.cache,
            }
        }

        fn local(&mut self, alias: &str, user: &str, character: &str, server: &str) {
            self.accounts
                .insert(alias.into(), user.into(), "test".to_string().into());
            self.characters
                .upsert(
                    serde_json::from_value(json!({
                        "name": character, "account_alias": alias, "server": server
                    }))
                    .unwrap(),
                )
                .unwrap();
        }
    }

    fn target(raw: Value) -> LoginTarget {
        serde_json::from_value(raw).unwrap()
    }

    #[test]
    fn sso_uses_the_selected_account_even_if_its_character_matches_another_login() {
        let mut state = Roster {
            cache: AccountCache::from_full_state(&json!({"account_tree":{
                "clerics": {"characters": {"Alt": {}}},
                "alt": {"aliases":["clerics"]}
            }})),
            ..Roster::default()
        };
        state.local("alt", "private", "Other", "");
        for (backend, expected) in [
            ("Good Guys", Some(GREEN)),
            ("Kingdom", Some(GREEN)),
            ("Snipe Team", Some(BLUE)),
            ("Custom", None),
        ] {
            let mut row = json!({"kind":"ssoAccount","backend":backend,"account":"clerics"});
            let mut plan = LoginPlan {
                login: "clerics".into(),
                local_username: None,
                server: expected,
                character: None,
            };
            assert_eq!(
                resolve(&target(row.clone()), backend, &state.router()),
                Ok(plan.clone())
            );
            row["kind"] = json!("ssoCharacter");
            row["character"] = json!("Alt");
            plan.character = Some("Alt".into());
            assert_eq!(resolve(&target(row), backend, &state.router()), Ok(plan));
        }
    }

    #[test]
    fn sso_requires_a_current_unambiguous_row_and_matching_credential_route() {
        let mut state = Roster::default();
        let row = target(
            json!({"kind":"ssoCharacter","backend":"Kingdom","account":"main","character":"Pine"}),
        );
        let check = |r: &CredentialRouter<'_>| resolve(&row, "Kingdom", r);
        for tree in [
            json!({"other":{"aliases":["main"],"characters":{"Pine":{}}}}),
            json!({"main":{},"other":{"characters":{"Pine":{}}}}),
            json!({"main":{"characters":{"Pine":{}}},"Main":{}}),
        ] {
            state.cache = AccountCache::from_parts(&tree, &[], &[]);
            assert!(check(&state.router()).is_err());
        }
        state.cache =
            AccountCache::from_parts(&json!({"main":{"characters":{"Pine":{}}}}), &[], &[]);
        assert!(check(&state.router()).is_ok());
        assert!(resolve(&row, "Good Guys", &state.router()).is_err());
        assert!(check(&CredentialRouter {
            has_token: false,
            ..state.router()
        })
        .is_err());
        assert!(check(&CredentialRouter {
            proxy_only: true,
            ..state.router()
        })
        .is_err());
        state.skip.insert("main".into());
        assert!(check(&state.router()).is_err());
        state.skip.clear();
        state.local("other", "other", "Main", "");
        assert!(check(&state.router()).is_err());
        state.local("main", "private", "Other", "");
        assert!(check(&state.router()).is_err());
    }

    #[test]
    fn local_rows_bind_to_exact_server_and_account_alias() {
        let mut state = Roster::default();
        state.local("a", "a", "Pine", "blue");
        state.local("b", "second", "Pine", "P1999Green");
        let row = |id: &str, server: &str| {
            target(json!({
                "kind":"localCharacter", "account":id, "character":"Pine", "server":server
            }))
        };
        let router = CredentialRouter {
            has_token: false,
            ..state.router()
        };
        assert_eq!(
            resolve(&row("b", "P1999Green"), "Snipe Team", &router),
            Ok(LoginPlan {
                login: "b".into(),
                local_username: Some("second".into()),
                character: Some("Pine".into()),
                server: Some(GREEN)
            })
        );
        assert!(resolve(&row("a", "P1999Green"), "", &router).is_err());
        assert!(resolve(&row("b", ""), "", &router).is_err());
        let account = target(json!({"kind":"localAccount","account":"a"}));
        assert_eq!(
            resolve(&account, "Kingdom", &router),
            Ok(LoginPlan {
                login: "a".into(),
                local_username: Some("a".into()),
                character: None,
                server: None
            })
        );
        let alias = target(json!({"kind":"localAccount","account":"b"}));
        assert!(resolve(&alias, "", &router).is_err());
        state.accounts.remove("b");
        assert!(resolve(&row("b", "P1999Green"), "", &state.router()).is_err());
    }

    #[test]
    fn local_character_plan_tracks_alias_owner_but_not_password_changes() {
        let mut state = Roster::default();
        state.local("alias", "first", "Pine", "blue");
        let row = target(json!({
            "kind":"localCharacter", "account":"alias", "character":"Pine", "server":"blue"
        }));
        let plan = resolve(&row, "", &state.router()).unwrap();
        state
            .accounts
            .insert("alias".into(), "first".into(), "changed".to_string().into());
        assert_eq!(resolve(&row, "", &state.router()).unwrap(), plan);
        state.accounts.insert(
            "alias".into(),
            "second".into(),
            "changed".to_string().into(),
        );
        let reassigned = resolve(&row, "", &state.router()).unwrap();
        assert_eq!(plan.login, reassigned.login);
        assert_ne!(plan, reassigned);
    }

    #[test]
    fn server_names_are_canonical_and_only_known_servers_are_inferred() {
        for name in ["project1999", "blue", BLUE] {
            assert_eq!(world(name), Some("Project 1999: Blue (Velious, PvE)"));
        }
        for name in ["P1999Green", "green", GREEN] {
            assert_eq!(world(name), Some("Project 1999: Green (Velious, PvE)"));
        }
        for name in ["", "P99", "P1999PVP", "some green server"] {
            assert_eq!(world(name), None);
        }
    }

    #[test]
    fn rejects_extra_fields_and_control_characters_in_cached_login_names() {
        let forged = json!({"kind":"ssoAccount","backend":"Kingdom","account":"a","server":"Blue"});
        assert!(serde_json::from_value::<LoginTarget>(forged).is_err());
        let mut state = Roster::default();
        state.local("a", "a", "Pine\0Other", "");
        let row = target(
            json!({"kind":"localCharacter","account":"a","character":"Pine\0Other","server":""}),
        );
        assert!(resolve(&row, "", &state.router()).is_err());
    }
}
