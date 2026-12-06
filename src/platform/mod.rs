//! A per-profile item in the Linux Secret Service default persistent collection.
use anyhow::{Result, anyhow, ensure};
use secret_service::{
    EncryptionType,
    blocking::{Collection, SecretService},
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::api::{Credential, Redemption};

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Secret {
    Pending { origin: String, request: Redemption },
    Paired { origin: String, token: Credential },
    Rejected,
}

pub struct Keyring;

fn keyring_error(error: secret_service::Error) -> anyhow::Error {
    match error {
        secret_service::Error::Locked => anyhow!(
            "Keyring is locked. Unlock your default keyring in your desktop password manager, then retry."
        ),
        _ => anyhow!(
            "Secret Service is unavailable. Start your desktop keyring, set and unlock a persistent default collection, then retry."
        ),
    }
}

impl Keyring {
    fn access<T>(
        reference: &str,
        action: impl FnOnce(&Collection<'_>, std::collections::HashMap<&str, &str>) -> Result<T>,
    ) -> Result<T> {
        let service = SecretService::connect(EncryptionType::Dh).map_err(keyring_error)?;
        let collection = service.get_default_collection().map_err(keyring_error)?;
        if let Ok(session) = service.get_collection_by_alias("session") {
            ensure!(
                collection.collection_path != session.collection_path,
                "Select a persistent default keyring, not the session keyring, then retry."
            );
        }
        collection.ensure_unlocked().map_err(keyring_error)?;
        action(
            &collection,
            [("application", "nodus-desktop"), ("profile", reference)].into(),
        )
    }

    pub fn read(reference: &str) -> Result<Option<Secret>> {
        Self::access(reference, |collection, attrs| {
            let items = collection.search_items(attrs).map_err(keyring_error)?;
            ensure!(
                items.len() <= 1,
                "Duplicate keyring items for this profile. Resolve them in your keyring before retrying."
            );
            items.first().map(|item| {
                item.ensure_unlocked().map_err(keyring_error)?;
                let data = Zeroizing::new(item.get_secret().map_err(keyring_error)?);
                serde_json::from_slice(&data).map_err(|_| anyhow!("This profile’s protected pairing data is unreadable. Do not replace it while a redemption may be unresolved."))
            }).transpose()
        })
    }

    pub fn write(reference: &str, value: &Secret) -> Result<()> {
        let data = Zeroizing::new(
            serde_json::to_vec(value)
                .map_err(|_| anyhow!("Could not encode protected pairing data."))?,
        );
        Self::access(reference, |collection, attrs| {
            let items = collection
                .search_items(attrs.clone())
                .map_err(keyring_error)?;
            match items.as_slice() {
                [] => {
                    collection
                        .create_item(
                            "Nodus Desktop pairing",
                            attrs,
                            &data,
                            false,
                            "application/json",
                        )
                        .map_err(keyring_error)?;
                }
                [item] => {
                    item.ensure_unlocked().map_err(keyring_error)?;
                    item.set_secret(&data, "application/json")
                        .map_err(keyring_error)?;
                }
                _ => {
                    return Err(anyhow!(
                        "Duplicate keyring items for this profile. Resolve them in your keyring before retrying."
                    ));
                }
            }
            Ok(())
        })
    }
}
