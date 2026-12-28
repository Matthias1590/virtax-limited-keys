use std::fmt;
use std::str::FromStr;

use tonic::metadata::AsciiMetadataValue;
use tonic::service::Interceptor;
use tonic::{Request, Status};

#[derive(Clone)]
pub struct Proof(AsciiMetadataValue);

#[derive(Debug, thiserror::Error)]
#[error("a session token or an API key secret is one or more visible ASCII characters")]
pub struct InvalidProof;

impl FromStr for Proof {
    type Err = InvalidProof;

    fn from_str(secret: &str) -> Result<Self, Self::Err> {
        let visible = !secret.is_empty() && secret.bytes().all(|b| b.is_ascii_graphic());
        let mut bearer: AsciiMetadataValue = visible
            .then(|| format!("Bearer {secret}"))
            .ok_or(InvalidProof)?
            .parse()
            .map_err(|_| InvalidProof)?;
        bearer.set_sensitive(true);
        Ok(Self(bearer))
    }
}

impl fmt::Debug for Proof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proof").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct Carry {
    proof: Option<Proof>,
    /// The machine the calls are made for, if they are for one.
    machine: Option<AsciiMetadataValue>,
}

impl Carry {
    pub(crate) fn new(proof: Option<Proof>) -> Self {
        Self {
            proof,
            machine: None,
        }
    }

    pub(crate) fn for_machine(proof: Proof, machine: &str) -> Result<Self, InvalidMachine> {
        Ok(Self {
            proof: Some(proof),
            machine: Some(machine.parse().map_err(|_| InvalidMachine)?),
        })
    }
}

#[derive(Debug, thiserror::Error)]
#[error("a machine's id is visible ASCII characters")]
pub struct InvalidMachine;

impl Interceptor for Carry {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        if let Some(Proof(bearer)) = &self.proof {
            request
                .metadata_mut()
                .insert(crate::api::proof::METADATA, bearer.clone());
        }
        if let Some(machine) = &self.machine {
            request
                .metadata_mut()
                .insert(crate::api::proof::FOR_MACHINE, machine.clone());
        }
        Ok(request)
    }
}
