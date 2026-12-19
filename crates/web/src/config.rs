use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    /// Le premier signe ; tous sont acceptés à la vérification (rotation).
    pub session_secrets: Vec<String>,
    pub discord_client_id: String,
    pub discord_client_secret: String,
    pub discord_redirect_uri: String,
    pub discord_guild_id: String,
    pub port: u16,
    pub production: bool,
    /// Exposées par `/healthz` : `APP_VERSION` / `APP_COMMIT` (défauts `dev` / `unknown`).
    pub version: String,
    pub commit: String,
}

const REQUIRED: [&str; 6] =
    ["DATABASE_URL", "SESSION_SECRET", "DISCORD_CLIENT_ID", "DISCORD_CLIENT_SECRET", "DISCORD_REDIRECT_URI", "DISCORD_GUILD_ID"];

impl Config {
    pub fn from_env() -> Result<Config, String> {
        Self::parse(&std::env::vars().collect())
    }

    /// Valide les variables d'environnement ; le message d'erreur nomme chaque variable manquante.
    pub fn parse(source: &HashMap<String, String>) -> Result<Config, String> {
        let get = |k: &str| source.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
        let missing: Vec<_> = REQUIRED.into_iter().filter(|k| get(k).is_none()).collect();
        if !missing.is_empty() {
            return Err(format!("Variable(s) d'environnement manquante(s) : {}", missing.join(", ")));
        }
        let port = match get("PORT") {
            None => 3000,
            Some(p) => p.parse().ok().filter(|&p| p > 0).ok_or("Variable d'environnement PORT invalide")?,
        };
        let req = |k: &str| get(k).unwrap().to_string();
        Ok(Config {
            database_url: req("DATABASE_URL"),
            session_secrets: req("SESSION_SECRET")
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
            discord_client_id: req("DISCORD_CLIENT_ID"),
            discord_client_secret: req("DISCORD_CLIENT_SECRET"),
            discord_redirect_uri: req("DISCORD_REDIRECT_URI"),
            discord_guild_id: req("DISCORD_GUILD_ID"),
            port,
            production: source.get("APP_ENV").is_some_and(|v| v == "production"),
            version: get("APP_VERSION").unwrap_or("dev").to_string(),
            commit: get("APP_COMMIT").unwrap_or("unknown").to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> HashMap<String, String> {
        [
            ("DATABASE_URL", "postgres://db"),
            ("SESSION_SECRET", "a, b"),
            ("DISCORD_CLIENT_ID", "id"),
            ("DISCORD_CLIENT_SECRET", "sec"),
            ("DISCORD_REDIRECT_URI", "http://localhost:3000/auth/discord/callback"),
            ("DISCORD_GUILD_ID", "g"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect()
    }

    #[test]
    fn port_par_defaut_et_secrets_multiples() {
        let c = Config::parse(&base()).unwrap();
        assert_eq!(c.port, 3000);
        assert_eq!(c.session_secrets, ["a", "b"]);
    }

    #[test]
    fn variable_manquante_nommee() {
        let mut env = base();
        env.remove("DISCORD_GUILD_ID");
        assert!(Config::parse(&env).unwrap_err().contains("DISCORD_GUILD_ID"));
        env = base();
        env.insert("PORT".into(), "x".into());
        assert!(Config::parse(&env).is_err());
    }
}
