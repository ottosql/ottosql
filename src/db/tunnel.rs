//! Reaching a database over SSH (CONN-12). A listener on this computer, on a port
//! of its own that only this computer can reach, sends each connection made to it
//! through the SSH server to the database. So everything that connects, the pool,
//! Stop's second connection and the read-only connections alike, only has to be
//! pointed at that port.
//!
//! The SSH connection is dialled again when the next database connection needs it,
//! if it's dropped. `~/.ssh/config` isn't read, and `~/.ssh/known_hosts` is read,
//! never written: a server trusted here is saved with the connection.

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::Error;
use russh::client::{self, Handle};
use russh::keys::{
    self, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate, known_hosts,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::{Failure, HostKey, time_limit};
use crate::model::{ConnectionConfig, SshSettings, expand_home};

/// How often an idle SSH connection says it's alive, so nothing between drops it.
/// Four unanswered, about a minute, and it counts as gone, failing what's running on it.
const KEEPALIVE: Duration = Duration::from_secs(15);
/// Tried in this order when no identity file is named, as OpenSSH does.
const DEFAULT_KEYS: [&str; 3] = ["~/.ssh/id_ed25519", "~/.ssh/id_ecdsa", "~/.ssh/id_rsa"];

/// A way through. It ends when this is dropped.
pub(super) struct Tunnel {
    port: u16,
    listening: JoinHandle<()>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

impl Tunnel {
    /// A tunnel, if this connection goes over SSH: signed in, and with the database
    /// shown to be within the server's reach, so a failure can say which part failed.
    pub(super) async fn for_connection(
        cfg: &ConnectionConfig,
        secret: Option<String>,
    ) -> Result<Option<Self>, Failure> {
        if !cfg.ssh.enabled || cfg.driver == crate::model::Driver::Sqlite {
            return Ok(None);
        }
        let route = Arc::new(Route {
            ssh: cfg.ssh.clone(),
            secret,
            database: (cfg.server.host.clone(), cfg.server.port),
            limit: time_limit(cfg),
        });
        let ssh = Arc::new(route.dial().await?);
        let reached = route.forward(&ssh).await?;
        let _ = reached.close().await;
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| Failure::plain(format!("Couldn't open a local port for SSH: {e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| Failure::plain(format!("Couldn't open a local port for SSH: {e}")))?
            .port();
        let listening = tokio::spawn(route.serve(listener, ssh));
        Ok(Some(Self { port, listening }))
    }

    /// The port on this computer that leads to the database.
    pub(super) fn port(&self) -> u16 {
        self.port
    }
}

/// What it takes to get through, kept to dial again.
struct Route {
    ssh: SshSettings,
    secret: Option<String>,
    database: (String, u16),
    limit: Duration,
}

impl Route {
    async fn serve(self: Arc<Self>, listener: TcpListener, mut ssh: Arc<Handle<Client>>) {
        loop {
            let Ok((local, _)) = listener.accept().await else {
                // Out of file handles, say. It won't clear by asking at once.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            if ssh.is_closed() {
                match self.dial().await {
                    Ok(again) => ssh = Arc::new(again),
                    // It sees the connection close, and says so as any lost connection does.
                    Err(_) => continue,
                }
            }
            let (route, ssh) = (self.clone(), ssh.clone());
            tokio::spawn(async move {
                let _ = route.carry(local, &ssh).await;
            });
        }
    }

    async fn carry(&self, mut local: TcpStream, ssh: &Handle<Client>) -> Result<(), Failure> {
        let _ = local.set_nodelay(true);
        let mut remote = self.forward(ssh).await?.into_stream();
        let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
        Ok(())
    }

    /// A channel from the SSH server to the database.
    async fn forward(&self, ssh: &Handle<Client>) -> Result<russh::Channel<client::Msg>, Failure> {
        let (host, port) = &self.database;
        let unreachable = || {
            Failure::new(
                format!("The SSH server couldn't reach {host}:{port}"),
                "The host and port are as the SSH server sees them. Is the database running, and can that server reach it?",
            )
        };
        timeout(self.limit, ssh.channel_open_direct_tcpip(host.clone(), u32::from(*port), "127.0.0.1", 0))
            .await
            .map_err(|_| unreachable())?
            .map_err(|_| unreachable())
    }

    /// Connects to the SSH server and signs in.
    async fn dial(&self) -> Result<Handle<Client>, Failure> {
        let at = format!("{}:{}", self.ssh.host, self.ssh.port);
        timeout(self.limit, self.dial_within()).await.unwrap_or_else(|_| {
            Err(Failure::new(
                format!("The SSH server at {at} didn't answer within {} s", self.limit.as_secs()),
                "Check the SSH host and port, and that nothing is blocking the way there.",
            ))
        })
    }

    async fn dial_within(&self) -> Result<Handle<Client>, Failure> {
        let problem = Arc::new(Mutex::new(None));
        let handler = Client {
            host: self.ssh.host.clone(),
            port: self.ssh.port,
            trusted: self.ssh.trusted_key.clone(),
            problem: problem.clone(),
        };
        let config = Arc::new(client::Config {
            keepalive_interval: Some(KEEPALIVE),
            nodelay: true,
            ..Default::default()
        });
        let connected = client::connect(config, (self.ssh.host.as_str(), self.ssh.port), handler).await;
        let mut ssh = match connected {
            Ok(ssh) => ssh,
            Err(error) => {
                let problem = problem.lock().expect("host key").take();
                return Err(match problem {
                    Some(key) => host_key_failure(&self.ssh.host, key),
                    None => connect_failure(&error, &self.ssh),
                });
            }
        };
        self.sign_in(&mut ssh).await?;
        Ok(ssh)
    }

    /// With the identity file if one's named, the secret being its passphrase and
    /// never sent anywhere. If not: the agent, the usual keys, then the secret as a password.
    async fn sign_in(&self, ssh: &mut Handle<Client>) -> Result<(), Failure> {
        let user = self.user()?;
        let secret = self.secret.as_deref().filter(|secret| !secret.is_empty());
        let identity = self.ssh.identity_file.trim();
        if !identity.is_empty() {
            if identity.ends_with(".pub") {
                return Err(Failure::new(
                    "That's the public half of the key",
                    "Choose the file with the same name, without .pub.",
                ));
            }
            let key = keys::load_secret_key(expand_home(identity), secret)
                .map_err(|e| identity_failure(&e, identity, secret.is_some()))?;
            if with_key(ssh, &user, key).await {
                return Ok(());
            }
            return Err(Failure::new(
                format!("The SSH server at {} refused this sign-in", self.ssh.host),
                "Check the SSH user, and that the server allows this identity file's key.",
            ));
        }
        if with_agent(ssh, &user).await {
            return Ok(());
        }
        for path in DEFAULT_KEYS {
            // What's not there, or needs a passphrase, can't be used without being named.
            if let Ok(key) = keys::load_secret_key(expand_home(path), None)
                && with_key(ssh, &user, key).await
            {
                return Ok(());
            }
        }
        if let Some(password) = secret
            && ssh.authenticate_password(&user, password).await.is_ok_and(|result| result.success())
        {
            return Ok(());
        }
        let tried = if secret.is_some() {
            "Tried your SSH agent, the keys in ~/.ssh and the password."
        } else {
            "Tried your SSH agent and the keys in ~/.ssh."
        };
        Err(Failure::new(
            format!("The SSH server at {} refused this sign-in", self.ssh.host),
            format!("{tried} Check the SSH user, or name an identity file."),
        ))
    }

    /// The SSH user, or as `ssh` would have it, the one signed in here.
    fn user(&self) -> Result<String, Failure> {
        let named = self.ssh.user.trim();
        if !named.is_empty() {
            return Ok(named.to_owned());
        }
        std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .map_err(|_| Failure::plain("Enter an SSH user."))
    }
}

async fn with_key(ssh: &mut Handle<Client>, user: &str, key: PrivateKey) -> bool {
    let hash = ssh.best_supported_rsa_hash().await.ok().flatten().flatten();
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
    ssh.authenticate_publickey(user, key).await.is_ok_and(|result| result.success())
}

#[cfg(unix)]
async fn with_agent(ssh: &mut Handle<Client>, user: &str) -> bool {
    use russh::keys::agent::AgentIdentity;
    use russh::keys::agent::client::AgentClient;

    let Ok(mut agent) = AgentClient::connect_env().await else { return false };
    let Ok(identities) = agent.request_identities().await else { return false };
    let hash = ssh.best_supported_rsa_hash().await.ok().flatten().flatten();
    for identity in identities {
        let AgentIdentity::PublicKey { key, .. } = identity else { continue };
        let hash = if key.algorithm().is_rsa() { hash } else { None };
        let signed_in = ssh.authenticate_publickey_with(user, key, hash, &mut agent).await;
        if signed_in.is_ok_and(|result| result.success()) {
            return true;
        }
    }
    false
}

/// Windows' agent isn't reached yet.
#[cfg(not(unix))]
async fn with_agent(_: &mut Handle<Client>, _: &str) -> bool {
    false
}

/// Checks the server is the one it should be, keeping what's wrong for the failure.
struct Client {
    host: String,
    port: u16,
    trusted: String,
    problem: Arc<Mutex<Option<HostKey>>>,
}

impl client::Handler for Client {
    type Error = Error;

    async fn check_server_key(&mut self, server: &PublicKeyOrCertificate) -> Result<bool, Error> {
        let key = match server {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(certificate) => {
                PublicKey::from(certificate.public_key().clone())
            }
        };
        let known_hosts = expand_home("~/.ssh/known_hosts");
        let problem = host_key_problem(&self.host, self.port, &key, &self.trusted, &known_hosts);
        let known = problem.is_none();
        *self.problem.lock().expect("host key") = problem;
        Ok(known)
    }
}

/// What's wrong with this key, if anything. One trusted here settles it; otherwise
/// it's what `known_hosts` says, and one that doesn't match what was known has changed.
fn host_key_problem(
    host: &str,
    port: u16,
    key: &PublicKey,
    trusted: &str,
    known_hosts: &Path,
) -> Option<HostKey> {
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    if fingerprint == trusted {
        return None;
    }
    match known_hosts::check_known_hosts_path(host, port, key, known_hosts) {
        Ok(true) => None,
        Err(keys::Error::KeyChanged { .. }) => Some(HostKey { fingerprint, changed: true }),
        _ => Some(HostKey { fingerprint, changed: !trusted.is_empty() }),
    }
}

fn host_key_failure(host: &str, key: HostKey) -> Failure {
    let HostKey { fingerprint, changed } = &key;
    let (message, hint) = if *changed {
        (
            "This SSH server's key has changed".to_owned(),
            format!(
                "It's now {fingerprint}. Someone may be intercepting the connection, or the server was rebuilt. \
                 Trust the new key only if whoever runs {host} confirms it."
            ),
        )
    } else {
        (
            format!("OttoSQL doesn't know the SSH server {host} yet"),
            format!(
                "Its key fingerprint is {fingerprint}. Trust it if that's what whoever runs the server expects."
            ),
        )
    };
    Failure { message, hint: Some(hint), host_key: Some(key), broken: false }
}

fn connect_failure(error: &Error, ssh: &SshSettings) -> Failure {
    let at = format!("{}:{}", ssh.host, ssh.port);
    let Error::IO(io) = error else {
        return Failure::plain(format!("The SSH connection to {at} failed: {error}"));
    };
    let text = io.to_string();
    if io.kind() == io::ErrorKind::ConnectionRefused {
        return Failure::new(
            format!("Connection refused by the SSH server at {at}"),
            "Nothing is listening there. Is the SSH port right?",
        );
    }
    let unresolved = ["lookup address", "nodename nor servname", "Name or service not known", "No such host"];
    if unresolved.iter().any(|needle| text.contains(needle)) {
        return Failure::new(format!("Couldn't find the SSH server {}", ssh.host), "Check the SSH host.");
    }
    Failure::plain(format!("The SSH connection to {at} failed: {text}"))
}

fn identity_failure(error: &keys::Error, identity: &str, had_secret: bool) -> Failure {
    match error {
        keys::Error::IO(io) if io.kind() == io::ErrorKind::NotFound => {
            Failure::new(format!("There's no identity file at {identity}"), "Check the path.")
        }
        keys::Error::KeyIsEncrypted if !had_secret => Failure::new(
            "This identity file needs its passphrase",
            "Enter it under Password or key passphrase.",
        ),
        keys::Error::KeyIsEncrypted => Failure::new(
            "That passphrase doesn't open the identity file",
            "Check the Password or key passphrase.",
        ),
        other if had_secret => Failure::new(
            "That passphrase doesn't open the identity file",
            format!("Check the Password or key passphrase. ({other})"),
        ),
        other => Failure::plain(format!("Couldn't read the identity file {identity}: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const OTHER: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";

    fn key(text: &str) -> PublicKey {
        PublicKey::from_openssh(text).unwrap()
    }

    /// What's asked of you for a server, by what's known of it.
    #[test]
    fn a_server_s_key_is_trusted_only_as_it_should_be() {
        let dir = tempfile::tempdir().unwrap();
        let hosts = dir.path().join("known_hosts");
        let fingerprint = key(KEY).fingerprint(HashAlg::Sha256).to_string();
        let problem = |trusted: &str| host_key_problem("bastion", 22, &key(KEY), trusted, &hosts);
        let unknown = Some(HostKey { fingerprint: fingerprint.clone(), changed: false });
        let changed = Some(HostKey { fingerprint: fingerprint.clone(), changed: true });

        // Nothing known of it, with no known_hosts file at all.
        assert_eq!(problem(""), unknown);
        // Trusted here, or by a key that isn't this one any more.
        assert_eq!(problem(&fingerprint), None);
        assert_eq!(problem("SHA256:something-else"), changed);

        // Known, under its name or not, and on another port it's another server.
        std::fs::write(&hosts, format!("bastion {KEY}\n")).unwrap();
        assert_eq!(problem(""), None);
        std::fs::write(&hosts, format!("elsewhere {KEY}\n")).unwrap();
        assert_eq!(problem(""), unknown);
        std::fs::write(&hosts, format!("[bastion]:2222 {KEY}\n")).unwrap();
        assert_eq!(problem(""), unknown);

        // Known as something else: refused, unless that's been looked at and trusted here.
        std::fs::write(&hosts, format!("bastion {OTHER}\n")).unwrap();
        assert_eq!(problem(""), changed);
        assert_eq!(problem(&fingerprint), None);
    }

    #[test]
    fn it_says_what_s_wrong_with_a_server_s_key() {
        let key = HostKey { fingerprint: "SHA256:abc".into(), changed: false };
        let failure = host_key_failure("bastion", key.clone());
        assert_eq!(failure.message, "OttoSQL doesn't know the SSH server bastion yet");
        assert!(failure.hint.unwrap().contains("SHA256:abc"));
        assert_eq!(failure.host_key, Some(key));

        let key = HostKey { fingerprint: "SHA256:abc".into(), changed: true };
        let failure = host_key_failure("bastion", key);
        assert_eq!(failure.message, "This SSH server's key has changed");
        assert!(failure.hint.unwrap().contains("intercepting"));
    }
}
