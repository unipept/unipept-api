use std::path::Path;

pub use errors::{IndexError, LoadIndexError};
/// Re-exported so the API can decode the annotations it is handed without taking its own
/// dependency on the index repository, and cannot end up on a different version of it.
pub use fa_compression;
pub use sa_index::peptide_search::{ProteinInfo, SearchResult, TaxaSearchResult};
use sa_index::{
    one_substitution::search_all_peptides_one_substitution,
    peptide_search::{search_all_peptides, search_all_peptides_taxa}
};
use sa_server::{ActiveSearcher, load_kmer_table_file, load_mapping_file, load_proteins_file, load_suffix_array_file};

mod errors;

pub struct Index {
    searcher: ActiveSearcher
}

impl Index {
    /// Loads the index files into the storage backend this binary was compiled for.
    ///
    /// Which backend that is comes from the `mmap` and `preloaded-*` features rather than from an
    /// argument; see `sa_server::backends`.
    /// `kmer_table_file` need not exist: the table is an accelerator, and an index without one
    /// searches the whole suffix array instead. When it is there, the binary search starts from
    /// precomputed bounds, which is a large saving on short peptides. It must have been built
    /// from the same suffix array — only a table built from a *larger* index is rejected, so a
    /// stale one left beside a grown index is accepted and answers wrongly.
    pub fn try_from_files(
        index_file: &str,
        proteins_file: &str,
        mapping_file: &str,
        kmer_table_file: &str
    ) -> Result<Self, IndexError> {
        tracing::info!(path = proteins_file, "loading proteins");
        let proteins =
            load_proteins_file(proteins_file).map_err(|err| LoadIndexError::LoadProteinsErrors(err.to_string()))?;

        tracing::info!(path = index_file, "loading suffix array");
        let suffix_array =
            load_suffix_array_file(index_file).map_err(|err| LoadIndexError::LoadSuffixArrayError(err.to_string()))?;

        tracing::info!(path = mapping_file, "loading mapping");
        let suffix_to_protein_index =
            load_mapping_file(mapping_file).map_err(|err| LoadIndexError::LoadMappingError(err.to_string()))?;

        // Each file is well-formed on its own; this is the only check that they came from the same
        // sa-builder run. Without it a stale mapping loads, reports ready, and answers wrongly.
        let mut searcher = ActiveSearcher::try_new(suffix_array, proteins, suffix_to_protein_index)
            .map_err(LoadIndexError::MismatchedIndexFiles)?;

        if Path::new(kmer_table_file).exists() {
            tracing::info!(path = kmer_table_file, "loading k-mer table");
            let table = load_kmer_table_file(kmer_table_file)
                .map_err(|err| LoadIndexError::LoadKmerTableError(err.to_string()))?;

            // Rejects a table whose bounds run past the end of this suffix array, which catches a
            // table built from a *larger* index. A table from a smaller one passes: sa-builder
            // writes no build identifier, so this is weaker than the `try_new` check above.
            searcher = searcher.try_with_kmer_table(table).map_err(LoadIndexError::MismatchedIndexFiles)?;
        } else {
            tracing::info!(path = kmer_table_file, "no k-mer table; searching the whole suffix array");
        }

        Ok(Self { searcher })
    }

    /// Searches `peptides` and returns every matching protein.
    ///
    /// The results borrow from both the index and `peptides`: accessions and annotations are read
    /// out of the index rather than copied, and the annotations are still `fa-compression`-encoded.
    pub fn analyse<'a>(
        &'a self,
        peptides: &'a [String],
        equate_il: bool,
        tryptic: bool,
        cutoff: Option<usize>
    ) -> Vec<SearchResult<'a>> {
        search_all_peptides(&self.searcher, peptides, cutoff.unwrap_or(10_000), equate_il, tryptic)
    }

    /// Like `analyse`, but returns the proteins that contain a peptide with exactly one residue substituted. Exact
    /// matches are not among them.
    pub fn analyse_one_substitution<'a>(
        &'a self,
        peptides: &'a [String],
        equate_il: bool,
        tryptic: bool,
        cutoff: Option<usize>
    ) -> Vec<SearchResult<'a>> {
        search_all_peptides_one_substitution(&self.searcher, peptides, cutoff.unwrap_or(10_000), equate_il, tryptic)
            .into_iter()
            .map(|result| SearchResult {
                sequence: result.sequence,
                proteins: result.proteins.into_iter().map(|matched| matched.protein).collect(),
                cutoff_used: result.cutoff_used
            })
            .collect()
    }

    /// Like `analyse`, but returns only deduplicated taxon IDs per peptide — no accession or
    /// annotation is retrieved at all. The `taxa` list in each result is sorted and deduplicated.
    pub fn analyse_taxa<'a>(
        &self,
        peptides: &'a [String],
        equate_il: bool,
        tryptic: bool,
        cutoff: Option<usize>
    ) -> Vec<TaxaSearchResult<'a>> {
        search_all_peptides_taxa(&self.searcher, peptides, cutoff.unwrap_or(10_000), equate_il, tryptic)
    }

    /// One line naming the storage backend of every index structure in this build.
    pub fn backend_summary() -> String {
        sa_server::backend_summary()
    }
}
