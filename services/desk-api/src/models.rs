//! Owner: task D. Provider session keys, held in memory only.
use domain::ids::ProviderId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct SessionKeyStore(Arc<Mutex<HashMap<ProviderId, String>>>);

impl SessionKeyStore {
    pub fn set(&self, provider: ProviderId, key: String) {
        crate::platform::lock(&self.0).insert(provider, key);
    }
    pub fn remove(&self, provider: ProviderId) {
        crate::platform::lock(&self.0).remove(&provider);
    }
    /// For the service-only credential route. The value is never logged or stored.
    pub fn get(&self, provider: ProviderId) -> Option<String> {
        crate::platform::lock(&self.0).get(&provider).cloned()
    }
    pub fn contains(&self, provider: ProviderId) -> bool {
        crate::platform::lock(&self.0).contains_key(&provider)
    }
}

/// Never prints keys.
impl std::fmt::Debug for SessionKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKeyStore(..)")
    }
}
