//! Application-defined ports of `bento/application/events.py`, here so adapters can implement them.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::events::ChangeTopic;

#[async_trait]
pub trait ChangeSignaturesPort: Send + Sync {
    async fn signatures(&self, topics: &HashSet<ChangeTopic>) -> Result<HashMap<ChangeTopic, String>, DomainError>;
}
