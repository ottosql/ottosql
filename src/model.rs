//! Saved connections, and the editable draft the connect form works on.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    #[default]
    Postgres,
    Mysql,
    Mariadb,
    Sqlite,
}

impl Driver {
    pub const ALL: [Driver; 4] = [Driver::Postgres, Driver::Mysql, Driver::Mariadb, Driver::Sqlite];

    pub fn label(self) -> &'static str {
        match self {
            Driver::Postgres => "PostgreSQL",
            Driver::Mysql => "MySQL",
            Driver::Mariadb => "MariaDB",
            Driver::Sqlite => "SQLite",
        }
    }

    /// Lowercase name used when a connection name has to be made up.
    pub fn short(self) -> &'static str {
        match self {
            Driver::Postgres => "postgres",
            Driver::Mysql => "mysql",
            Driver::Mariadb => "mariadb",
            Driver::Sqlite => "sqlite",
        }
    }

    pub fn default_port(self) -> Option<u16> {
        match self {
            Driver::Postgres => Some(5432),
            Driver::Mysql | Driver::Mariadb => Some(3306),
            Driver::Sqlite => None,
        }
    }

    /// What the User box shows while it's empty: MySQL's and MariaDB's own
    /// default, which an empty box signs in as; PostgreSQL has none, so it
    /// asks for one, and the form won't go on without it (2026-12-18).
    pub fn user_hint(self) -> &'static str {
        match self {
            Driver::Postgres => "<your username>",
            Driver::Mysql | Driver::Mariadb => "root",
            Driver::Sqlite => "",
        }
    }
}

/// Where a connection points. Staging and prod are guarded: the workspace asks
/// before any write runs against them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    #[default]
    Local,
    Dev,
    Staging,
    Prod,
}

impl Environment {
    pub const ALL: [Environment; 4] =
        [Environment::Local, Environment::Dev, Environment::Staging, Environment::Prod];

    pub fn label(self) -> &'static str {
        match self {
            Environment::Local => "Local",
            Environment::Dev => "Dev",
            Environment::Staging => "Staging",
            Environment::Prod => "Prod",
        }
    }

    pub fn is_guarded(self) -> bool {
        matches!(self, Environment::Staging | Environment::Prod)
    }

    pub fn note(self) -> Option<&'static str> {
        match self {
            Environment::Staging => {
                Some("Staging: writes on this connection will require confirmation before they run.")
            }
            // As Staging's: Prod asks the same, and Safe Mode isn't built (SEC-5;
            // until 2026-12-13 this promised it).
            Environment::Prod => {
                Some("Prod: writes on this connection will require confirmation before they run.")
            }
            Environment::Local | Environment::Dev => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PgSsl {
    Disable,
    #[default]
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

impl PgSsl {
    pub const ALL: [PgSsl; 5] =
        [PgSsl::Disable, PgSsl::Prefer, PgSsl::Require, PgSsl::VerifyCa, PgSsl::VerifyFull];

    pub fn label(self) -> &'static str {
        match self {
            PgSsl::Disable => "disable",
            PgSsl::Prefer => "prefer",
            PgSsl::Require => "require",
            PgSsl::VerifyCa => "verify-ca",
            PgSsl::VerifyFull => "verify-full",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MyTls {
    Disabled,
    #[default]
    Preferred,
    Required,
    VerifyCa,
    VerifyIdentity,
}

impl MyTls {
    pub const ALL: [MyTls; 5] =
        [MyTls::Disabled, MyTls::Preferred, MyTls::Required, MyTls::VerifyCa, MyTls::VerifyIdentity];

    pub fn label(self) -> &'static str {
        match self {
            MyTls::Disabled => "Disabled",
            MyTls::Preferred => "Preferred",
            MyTls::Required => "Required",
            MyTls::VerifyCa => "Verify CA",
            MyTls::VerifyIdentity => "Verify Identity",
        }
    }
}

/// Socket settings shared by PostgreSQL, MySQL and MariaDB.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerSettings {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    pub pg_ssl: PgSsl,
    pub my_tls: MyTls,
    pub timeout_secs: u32,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 5432,
            user: String::new(),
            database: String::new(),
            pg_ssl: PgSsl::default(),
            my_tls: MyTls::default(),
            timeout_secs: 10,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileSettings {
    pub path: String,
    pub read_only: bool,
    pub foreign_keys: bool,
}

impl Default for FileSettings {
    fn default() -> Self {
        Self { path: String::new(), read_only: false, foreign_keys: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshSettings {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identity_file: String,
    /// Whether a password or key passphrase is stored, under [`ssh_secret_id`].
    pub secret_saved: bool,
    /// The fingerprint of the server's key, once it's been trusted here.
    pub trusted_key: String,
}

/// Where a connection's SSH password or key passphrase is stored, beside its
/// database password.
pub fn ssh_secret_id(connection: Uuid) -> Uuid {
    Uuid::new_v5(&connection, b"ssh")
}

impl Default for SshSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 22,
            user: String::new(),
            identity_file: String::new(),
            secret_saved: false,
            trusted_key: String::new(),
        }
    }
}

/// A connection as stored in `connections.json`. The password is never part of
/// it; `password_saved` only records that the app's secret store holds one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub id: Uuid,
    pub name: String,
    pub driver: Driver,
    #[serde(default)]
    pub environment: Environment,
    #[serde(default)]
    pub server: ServerSettings,
    #[serde(default)]
    pub file: FileSettings,
    #[serde(default)]
    pub ssh: SshSettings,
    #[serde(default)]
    pub password_saved: bool,
}

impl ConnectionConfig {
    /// The mono line under the name in the library: `host:port/db` or the file path.
    pub fn target_label(&self) -> String {
        match self.driver {
            Driver::Sqlite => abbreviate_home(&self.file.path),
            Driver::Postgres | Driver::Mysql | Driver::Mariadb => {
                let s = &self.server;
                if s.database.is_empty() {
                    format!("{}:{}", s.host, s.port)
                } else {
                    format!("{}:{}/{}", s.host, s.port, s.database)
                }
            }
        }
    }

    /// The database on the server it names; None for SQLite, whose file is
    /// its database, or when it names none.
    pub fn server_database(&self) -> Option<&str> {
        match self.driver {
            Driver::Postgres | Driver::Mysql | Driver::Mariadb => {
                Some(self.server.database.as_str()).filter(|d| !d.is_empty())
            }
            Driver::Sqlite => None,
        }
    }

    /// The database connecting puts it on, as far as its settings tell:
    /// PostgreSQL's default is the user's name.
    pub fn opens_on(&self) -> Option<&str> {
        self.server_database().or(match self.driver {
            Driver::Postgres => Some(self.server.user.as_str()).filter(|u| !u.is_empty()),
            Driver::Mysql | Driver::Mariadb | Driver::Sqlite => None,
        })
    }
}

/// Which form field a validation message belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Host,
    Port,
    User,
    Database,
    Timeout,
    Path,
    SshHost,
    SshPort,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Invalid {
    pub field: Field,
    pub message: String,
}

impl Invalid {
    fn new(field: Field, message: &str) -> Self {
        Self { field, message: message.to_owned() }
    }
}

/// The connect form's state. Numbers stay as text until validated so a
/// half-typed port never gets clamped or rejected mid-keystroke.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub id: Uuid,
    pub name: String,
    pub driver: Driver,
    pub environment: Environment,
    pub host: String,
    pub port: String,
    pub user: String,
    /// `None` keeps whatever password the app holds; `Some` replaces it on save.
    pub password: Option<String>,
    pub database: String,
    pub pg_ssl: PgSsl,
    pub my_tls: MyTls,
    pub timeout: String,
    pub path: String,
    pub read_only: bool,
    pub foreign_keys: bool,
    pub ssh_enabled: bool,
    pub ssh_host: String,
    pub ssh_port: String,
    pub ssh_user: String,
    pub ssh_identity: String,
    /// Typed in the form; `None` until then, as for the password.
    pub ssh_secret: Option<String>,
    pub ssh_secret_saved: bool,
    pub ssh_trusted_key: String,
}

impl Draft {
    pub fn new() -> Self {
        let config = ConnectionConfig {
            id: Uuid::new_v4(),
            name: String::new(),
            driver: Driver::default(),
            environment: Environment::default(),
            server: ServerSettings::default(),
            file: FileSettings::default(),
            ssh: SshSettings::default(),
            password_saved: false,
        };
        Self::from_config(&config)
    }

    pub fn from_config(c: &ConnectionConfig) -> Self {
        Self {
            id: c.id,
            name: c.name.clone(),
            driver: c.driver,
            environment: c.environment,
            host: c.server.host.clone(),
            port: c.server.port.to_string(),
            user: c.server.user.clone(),
            password: None,
            database: c.server.database.clone(),
            pg_ssl: c.server.pg_ssl,
            my_tls: c.server.my_tls,
            timeout: c.server.timeout_secs.to_string(),
            path: c.file.path.clone(),
            read_only: c.file.read_only,
            foreign_keys: c.file.foreign_keys,
            ssh_enabled: c.ssh.enabled,
            ssh_host: c.ssh.host.clone(),
            ssh_port: c.ssh.port.to_string(),
            ssh_user: c.ssh.user.clone(),
            ssh_identity: c.ssh.identity_file.clone(),
            ssh_secret: None,
            ssh_secret_saved: c.ssh.secret_saved,
            ssh_trusted_key: c.ssh.trusted_key.clone(),
        }
    }

    /// Switch drivers, carrying the port along when it was still the old default.
    pub fn set_driver(&mut self, driver: Driver) {
        let old_default = self.driver.default_port().map(|p| p.to_string());
        let port = self.port.trim();
        if (port.is_empty() || old_default.as_deref() == Some(port))
            && let Some(p) = driver.default_port()
        {
            self.port = p.to_string();
        }
        self.driver = driver;
    }

    /// The typed name, or one derived from where the connection points.
    pub fn effective_name(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
        match self.driver {
            Driver::Sqlite => Path::new(self.path.trim())
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| "sqlite".into()),
            Driver::Postgres | Driver::Mysql | Driver::Mariadb => {
                let base =
                    if self.database.trim().is_empty() { self.host.trim() } else { self.database.trim() };
                let base = if base.is_empty() { "untitled" } else { base };
                format!("{base} · {}", self.driver.short())
            }
        }
    }

    pub fn to_config(&self, password_saved: bool) -> Result<ConnectionConfig, Invalid> {
        let server_based = self.driver != Driver::Sqlite;
        let parse_port = |text: &str, field| {
            text.trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(|| Invalid::new(field, "Port must be a number from 1 to 65535."))
        };

        let mut server = ServerSettings {
            host: self.host.trim().to_owned(),
            port: self.driver.default_port().unwrap_or(5432),
            user: self.user.trim().to_owned(),
            database: self.database.trim().to_owned(),
            pg_ssl: self.pg_ssl,
            my_tls: self.my_tls,
            timeout_secs: 10,
        };
        let mut ssh = SshSettings {
            enabled: self.ssh_enabled,
            host: self.ssh_host.trim().to_owned(),
            port: 22,
            user: self.ssh_user.trim().to_owned(),
            identity_file: self.ssh_identity.trim().to_owned(),
            secret_saved: match &self.ssh_secret {
                Some(secret) => !secret.is_empty(),
                None => self.ssh_secret_saved,
            },
            trusted_key: self.ssh_trusted_key.clone(),
        };

        if server_based {
            if server.host.is_empty() {
                return Err(Invalid::new(Field::Host, "Host is required."));
            }
            server.port = parse_port(&self.port, Field::Port)?;
            // PostgreSQL has no user to stand in for an empty one; MySQL's and
            // MariaDB's is root, which their box shows (2026-12-18).
            if self.driver == Driver::Postgres && server.user.is_empty() {
                return Err(Invalid::new(Field::User, "User is required."));
            }
            // MySQL and MariaDB with none would put every database's tables in one
            // list; PostgreSQL's default is the user's own (decided 2026-11-13).
            let needs_database = match self.driver {
                Driver::Mysql | Driver::Mariadb => true,
                Driver::Postgres | Driver::Sqlite => false,
            };
            if needs_database && server.database.is_empty() {
                return Err(Invalid::new(Field::Database, "Database is required."));
            }
            server.timeout_secs =
                self.timeout.trim().parse::<u32>().ok().filter(|t| (1..=300).contains(t)).ok_or_else(
                    || Invalid::new(Field::Timeout, "Timeout must be between 1 and 300 seconds."),
                )?;
            if ssh.enabled {
                if ssh.host.is_empty() {
                    return Err(Invalid::new(Field::SshHost, "SSH host is required when SSH is on."));
                }
                ssh.port = parse_port(&self.ssh_port, Field::SshPort)?;
            }
        } else if self.path.trim().is_empty() {
            return Err(Invalid::new(Field::Path, "Choose a database file."));
        }

        // Fields that don't apply to the current driver keep their last good
        // value so switching drivers back and forth loses nothing.
        if !server_based {
            server.port = self.port.trim().parse().unwrap_or(server.port);
            server.timeout_secs = self.timeout.trim().parse().unwrap_or(server.timeout_secs);
        }
        if !ssh.enabled {
            ssh.port = self.ssh_port.trim().parse().unwrap_or(22);
        }

        Ok(ConnectionConfig {
            id: self.id,
            name: self.effective_name(),
            driver: self.driver,
            environment: self.environment,
            server,
            file: FileSettings {
                path: self.path.trim().to_owned(),
                read_only: self.read_only,
                foreign_keys: self.foreign_keys,
            },
            ssh,
            password_saved: match &self.password {
                Some(p) => !p.is_empty(),
                None => password_saved,
            },
        })
    }
}

impl Default for Draft {
    fn default() -> Self {
        Self::new()
    }
}

pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), directories::BaseDirs::new()) {
        (Some(rest), Some(dirs)) => dirs.home_dir().join(rest),
        _ => PathBuf::from(path),
    }
}

pub fn abbreviate_home(path: &str) -> String {
    if let Some(dirs) = directories::BaseDirs::new()
        && let Ok(rest) = Path::new(path).strip_prefix(dirs.home_dir())
    {
        return format!("~/{}", rest.display());
    }
    path.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_round_trips_through_config() {
        let mut d = Draft::new();
        d.name = "app".into();
        d.user = "app".into();
        d.database = "app".into();
        d.environment = Environment::Prod;
        let cfg = d.to_config(false).unwrap();
        assert_eq!(Draft::from_config(&cfg), d);
    }

    #[test]
    fn switching_driver_moves_a_default_port_but_keeps_a_custom_one() {
        let mut d = Draft::new();
        d.set_driver(Driver::Mysql);
        assert_eq!(d.port, "3306");
        d.port = "6033".into();
        d.set_driver(Driver::Postgres);
        assert_eq!(d.port, "6033");
    }

    #[test]
    fn mariadb_is_a_driver_of_its_own_with_mysql_s_settings() {
        let mut d = Draft::new();
        d.set_driver(Driver::Mysql);
        d.port = "3307".into();
        d.set_driver(Driver::Mariadb);
        assert_eq!(d.port, "3307");
        d.database = "catalog".into();
        let cfg = d.to_config(false).unwrap();
        assert_eq!(cfg.name, "catalog · mariadb");
        let saved = serde_json::to_value(&cfg).unwrap();
        assert_eq!(saved["driver"], "mariadb");
        assert_eq!(serde_json::from_value::<ConnectionConfig>(saved).unwrap(), cfg);
    }

    #[test]
    fn validation_names_the_offending_field() {
        let mut d = Draft::new();
        d.port = "99999".into();
        assert_eq!(d.to_config(false).unwrap_err().field, Field::Port);
        d.port = "5432".into();
        assert_eq!(d.to_config(false).unwrap_err().field, Field::User, "PostgreSQL has none to stand in");
        d.user = "app".into();
        d.timeout = "0".into();
        assert_eq!(d.to_config(false).unwrap_err().field, Field::Timeout);
        d.timeout = "10".into();
        d.ssh_enabled = true;
        assert_eq!(d.to_config(false).unwrap_err().field, Field::SshHost);
        d.set_driver(Driver::Sqlite);
        assert_eq!(d.to_config(false).unwrap_err().field, Field::Path);
    }

    #[test]
    fn sqlite_draft_ignores_server_fields() {
        let mut d = Draft::new();
        d.set_driver(Driver::Sqlite);
        d.path = "/tmp/shop.sqlite3".into();
        d.host.clear();
        d.port = "junk".into();
        let cfg = d.to_config(false).unwrap();
        assert_eq!(cfg.name, "shop.sqlite3");
    }

    #[test]
    fn the_database_a_connection_opens_on() {
        let mut d = Draft::new();
        // PostgreSQL's default is the user's database.
        d.user = "alice".into();
        let pg = d.to_config(false).unwrap();
        assert_eq!((pg.server_database(), pg.opens_on()), (None, Some("alice")));
        d.database = "analytics".into();
        let pg = d.to_config(false).unwrap();
        assert_eq!((pg.server_database(), pg.opens_on()), (Some("analytics"), Some("analytics")));
        // MySQL and MariaDB name theirs; SQLite's file is its database.
        for driver in [Driver::Mysql, Driver::Mariadb] {
            d.set_driver(driver);
            d.database.clear();
            assert_eq!(d.to_config(false).unwrap_err().field, Field::Database);
            d.database = "shop".into();
            assert_eq!(d.to_config(false).unwrap().opens_on(), Some("shop"));
        }
        d.set_driver(Driver::Sqlite);
        d.path = "/tmp/shop.sqlite3".into();
        assert_eq!(d.to_config(false).unwrap().opens_on(), None);
    }

    #[test]
    fn names_are_derived_when_left_empty() {
        let mut d = Draft::new();
        assert_eq!(d.effective_name(), "localhost · postgres");
        d.database = "analytics".into();
        assert_eq!(d.effective_name(), "analytics · postgres");
    }

    #[test]
    fn password_saved_tracks_edits() {
        let mut d = Draft::new();
        d.user = "app".into();
        assert!(d.to_config(true).unwrap().password_saved);
        d.password = Some(String::new());
        assert!(!d.to_config(true).unwrap().password_saved);
        d.password = Some("hunter2".into());
        assert!(d.to_config(false).unwrap().password_saved);
    }
}
