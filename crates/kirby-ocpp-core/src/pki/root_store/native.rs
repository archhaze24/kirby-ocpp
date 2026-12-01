use chrono::{DateTime, Utc};

use super::{InstallRejection, RootDelete, RootInstall, RootKind, RootStore, StoredRoot};
use crate::ocpp::messages::{CertificateHashData, HashAlgorithm};
use crate::pki::x509::{CertificateSummary, ParsedCert, parse_pem_chain, same_hash};

impl<K: RootKind> RootStore<K> {
    fn parsed_roots(&self) -> Vec<(K, ParsedCert)> {
        self.roots
            .iter()
            .filter_map(|r| {
                parse_pem_chain(&r.pem)
                    .ok()
                    .and_then(|mut c| (c.len() == 1).then(|| c.remove(0)))
                    .map(|c| (r.kind, c))
            })
            .collect()
    }

    /// `InstallCertificate`. Re-installing a certificate that is present is
    /// [`RootInstall::AlreadyInstalled`] and does not use more space; a full store refuses.
    ///
    /// With `arcc_kind` (`AdditionalRootCertificateCheck`) equal to `kind` and an installed
    /// root of that kind, the new root must be signed by that root (else refused); it then
    /// replaces it, the old root stays as the fallback and an older fallback goes. It need not
    /// be self-signed in that case.
    pub fn install(
        &mut self,
        kind: K,
        pem: &str,
        now: DateTime<Utc>,
        max_entries: usize,
        max_pem_len: usize,
        arcc_kind: Option<K>,
    ) -> RootInstall {
        use InstallRejection::{
            NotSelfSigned, NotSignedByCurrentRoot, NotSingle, NotValidNow, StoreFull, TooLong,
            Unparsable,
        };
        if pem.len() > max_pem_len {
            return RootInstall::Rejected(TooLong);
        }
        let Ok(mut parsed) = parse_pem_chain(pem) else {
            return RootInstall::Rejected(Unparsable);
        };
        if parsed.len() != 1 {
            return RootInstall::Rejected(NotSingle);
        }
        let cert = parsed.remove(0);
        if !cert.valid_at(now) {
            return RootInstall::Rejected(NotValidNow);
        }
        let new_hash = cert.root_hash_data(HashAlgorithm::Sha256);
        if self.parsed_roots().iter().any(|(k, c)| {
            *k == kind && same_hash(&c.root_hash_data(HashAlgorithm::Sha256), &new_hash)
        }) {
            return RootInstall::AlreadyInstalled;
        }
        let primaries: Vec<usize> = if arcc_kind == Some(kind) {
            self.roots
                .iter()
                .enumerate()
                .filter(|(_, r)| r.kind == kind && !r.fallback)
                .map(|(index, _)| index)
                .collect()
        } else {
            Vec::new()
        };
        if primaries.is_empty() {
            if !cert.is_self_signed() {
                return RootInstall::Rejected(NotSelfSigned);
            }
            if self.roots.len() >= max_entries {
                return RootInstall::Rejected(StoreFull);
            }
            self.roots.push(StoredRoot {
                kind,
                pem: pem.trim().to_owned(),
                fallback: false,
            });
            return RootInstall::Installed;
        }
        // M05.FR.09 / FR.10: the new root must be signed by the root it replaces.
        let signer = primaries.iter().copied().find(|&index| {
            self.roots
                .get(index)
                .and_then(|r| parse_pem_chain(&r.pem).ok())
                .and_then(|c| c.into_iter().next())
                .is_some_and(|old| cert.signed_by(&old))
        });
        let Some(signer) = signer else {
            return RootInstall::Rejected(NotSignedByCurrentRoot);
        };
        // M05.FR.08: one root plus one fallback; everything else of this kind goes.
        let kept = self.roots.iter().filter(|r| r.kind != kind).count();
        if kept + 2 > max_entries {
            return RootInstall::Rejected(StoreFull);
        }
        let mut index = 0;
        self.roots.retain_mut(|r| {
            let keep = r.kind != kind || index == signer;
            if keep && r.kind == kind {
                r.fallback = true;
            }
            index += 1;
            keep
        });
        self.roots.push(StoredRoot {
            kind,
            pem: pem.trim().to_owned(),
            fallback: false,
        });
        RootInstall::Installed
    }

    /// `DeleteCertificate` of an installed root, matched with the hash algorithm of `wanted`.
    /// With `keep_last` the last root of that kind cannot go ([`RootDelete::KeptLast`]). When
    /// the deleted root was the successor of a fallback, the fallback becomes the root again.
    pub fn delete(&mut self, wanted: &CertificateHashData, keep_last: Option<K>) -> RootDelete<K> {
        let found = self.roots.iter().enumerate().find_map(|(index, r)| {
            let cert = parse_pem_chain(&r.pem).ok()?.into_iter().next()?;
            same_hash(&cert.root_hash_data(wanted.hash_algorithm), wanted)
                .then_some((index, r.kind))
        });
        let Some((index, kind)) = found else {
            return RootDelete::NotFound;
        };
        if keep_last == Some(kind) && self.roots.iter().filter(|r| r.kind == kind).count() <= 1 {
            return RootDelete::KeptLast;
        }
        self.roots.remove(index);
        // A kind left with only its fallback: the fallback is the root again.
        let orphaned: Vec<K> = self
            .roots
            .iter()
            .filter(|r| r.fallback)
            .map(|r| r.kind)
            .filter(|k| !self.roots.iter().any(|r| r.kind == *k && !r.fallback))
            .collect();
        for r in &mut self.roots {
            if orphaned.contains(&r.kind) {
                r.fallback = false;
            }
        }
        RootDelete::Deleted(kind)
    }

    /// `GetInstalledCertificateIds` of `kind` (SHA-256 hash data, the fallback included).
    pub fn ids(&self, kind: K) -> Vec<CertificateHashData> {
        self.parsed_roots()
            .into_iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, c)| c.root_hash_data(HashAlgorithm::Sha256))
            .collect()
    }

    /// Summaries of every installed root.
    pub fn summaries(&self) -> Vec<CertificateSummary> {
        self.parsed_roots()
            .into_iter()
            .map(|(k, c)| c.summary_with(k.label(), c.root_hash_data(HashAlgorithm::Sha256)))
            .collect()
    }

    /// Whether some certificate of `chain` is an installed root of `kind` or was issued by one
    /// (issuer name equals the root's subject; the signature is not verified). `None` when no
    /// root of `kind` is installed.
    pub fn chains_to_root(&self, kind: K, chain: &[ParsedCert]) -> Option<bool> {
        let roots: Vec<ParsedCert> = self
            .parsed_roots()
            .into_iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, cert)| cert)
            .collect();
        if roots.is_empty() {
            return None;
        }
        Some(chain.iter().any(|cert| {
            roots
                .iter()
                .any(|root| cert.der == root.der || cert.issued_by_name(root))
        }))
    }
}
