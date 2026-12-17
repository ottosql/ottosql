//! AI assistance (REQUIREMENTS.md §12): the providers OttoSQL talks to, the
//! API keys, a query tab's conversation, and what the AI is told.
//!
//! The keys and the API live in the egui context, as the run settings do,
//! so every window and the Settings window share them: [`install`], then
//! [`service`] wherever they're needed.

pub mod chat;
pub mod keys;
pub mod prompt;
pub mod provider;

use std::sync::Arc;

pub use keys::ApiKeys;
pub use provider::{Api, Model, Provider};

use crate::settings::Ai;

pub struct Service {
    pub keys: ApiKeys,
    pub api: Api,
}

impl Service {
    /// The key to send: `None` when the provider needs one and has none. An
    /// endpoint of the user's own has a key of its own, which may be nothing.
    pub fn key(&self, settings: &Ai) -> Option<String> {
        if settings.provider == Provider::Custom || settings.endpoint().is_some() {
            Some(self.keys.get_for_endpoint(settings.provider).unwrap_or_default())
        } else {
            self.keys.get(settings.provider)
        }
    }

    /// Whether there's a key to send, without opening it: asked every frame.
    pub fn has_key(&self, settings: &Ai) -> bool {
        settings.provider == Provider::Custom
            || settings.endpoint().is_some()
            || self.keys.has(settings.provider)
    }

    /// The API as these settings reach it.
    pub fn api_for(&self, settings: &Ai) -> Api {
        self.api.through(settings.provider, settings.endpoint())
    }
}

fn service_id() -> egui::Id {
    egui::Id::unique("ottosql-ai")
}

pub fn install(ctx: &egui::Context, service: Service) {
    ctx.data_mut(|d| d.insert_temp(service_id(), Arc::new(service)));
}

/// The installed keys and API; keys in memory and the real APIs when
/// nothing was installed.
pub fn service(ctx: &egui::Context) -> Arc<Service> {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(service_id(), || {
            Arc::new(Service { keys: ApiKeys::in_memory(), api: Api::default() })
        })
        .clone()
    })
}
