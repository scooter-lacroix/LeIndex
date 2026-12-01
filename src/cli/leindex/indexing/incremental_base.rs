//! Graph-only hydration of the authoritative predecessor for a writer.

use anyhow::{Context, Result, ensure};

use crate::cli::leindex::LeIndex;
use crate::graph::pdg::ProgramDependenceGraph;
use crate::storage::cas::CasStore;
use crate::storage::generation::{
    CURRENT_FILE, GENERATIONS_DIR, GenerationSnapshot, LayerKind, MANIFEST_FILE, PdgReader,
    read_current_generation, read_generation_manifest,
};
use crate::storage::{pdg_store, schema::Storage};

impl LeIndex {
    pub(super) fn incremental_base_pdg(&mut self) -> Result<ProgramDependenceGraph> {
        let root = self.storage_path().to_path_buf();
        if !root.join(CURRENT_FILE).try_exists()? {
            // Legacy stores before generation publication kept the graph in
            // the mutable DB; there is no immutable predecessor to prefer.
            return match self.take_owned_pdg() {
                Some(pdg) => Ok(pdg),
                None => Ok(pdg_store::load_pdg(&self.storage, &self.project_id)?),
            };
        }

        let generation = read_current_generation(&root).context("invalid CURRENT pointer")?;
        let published = root.join(GENERATIONS_DIR).join(generation.to_string());
        // An in-process graph can describe an older generation, or an
        // unpublished failed run. Drop it before decoding the committed graph
        // rather than holding two copies through incremental hydration.
        self.pdg = None;
        if !published.join(MANIFEST_FILE).try_exists()? {
            // Pre-CAS generations stored a full catalog mirror on disk. If
            // that mirror is missing too, fail instead of publishing a delta.
            let catalog = Storage::open_readonly(published.join("leindex.db"))?;
            return Ok(pdg_store::load_pdg(&catalog, &self.project_id)?);
        }

        let manifest = read_generation_manifest(&root, generation)?;
        ensure!(
            manifest.generation == generation,
            "CURRENT names {generation}, but its manifest identifies {}",
            manifest.generation
        );
        let hash = manifest
            .layers
            .get(&LayerKind::Pdg)
            .context("missing PDG layer")?;
        let cas = CasStore::open(root.join("cas"))?;
        // The caller holds the project write lock and retention always keeps
        // CURRENT. Open just the graph, not the catalog or search/neural
        // layers; this write-side requirement is not a reader rollout flag.
        let pdg = PdgReader::open(&cas.blob_path(hash))?;
        if pdg.version() == 2 {
            return Ok(pdg.to_program_dependence_graph()?);
        }

        // A v1 CAS graph is lossy, so legacy manifests must still hydrate
        // their graph from the catalog in the same committed generation.
        let snapshot = GenerationSnapshot::open(root)?;
        let catalog = Storage::open_readonly(snapshot.db_path())?;
        Ok(pdg_store::load_pdg(&catalog, &self.project_id)?)
    }
}
