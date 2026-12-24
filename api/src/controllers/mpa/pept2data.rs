use std::collections::HashSet;

use axum::{Json, extract::State};
use index::{Index, ProteinInfo, SearchResult};
use itertools::Itertools;
use serde::{Deserialize, Serialize};

use crate::{
    AppState,
    controllers::{
        api::{default_cutoff, default_validate_taxa},
        generate_handlers,
        mpa::{
            default_equate_il, default_one_substitution, default_report_taxa, default_report_taxa_fa, default_tryptic
        },
        request::Flag
    },
    errors::ApiError,
    helpers::{
        distinct_peptides,
        fa_helper::{FunctionalAggregation, TaxaAnnotations, calculate_fa, calculate_taxa_fa},
        filters::{
            UniprotFilter, crap_filter::CrapFilter, empty_filter::EmptyFilter, protein_filter::ProteinFilter,
            proteome_filter::ProteomeFilter, taxa_filter::TaxaFilter
        },
        lca_helper::calculate_lca,
        lineage_helper::get_lineage_array,
        sanitize_peptides
    }
};

/// The shortest peptide that is searched with a substitution; a shorter one gets no answer.
///
/// Thousands of unrelated proteins differ from a short peptide in one residue. They say nothing about it, and with
/// `tryptic` the search has to look at all of them, because only the tryptic ones count for the cutoff.
const MIN_ONE_SUBSTITUTION_LENGTH: usize = 13;

#[derive(Deserialize)]
pub struct Parameters {
    #[serde(default)]
    peptides: Vec<String>,
    #[serde(default = "default_equate_il")]
    equate_il: Flag,
    #[serde(default = "default_tryptic")]
    tryptic: Flag,
    /// Match each peptide of at least [`MIN_ONE_SUBSTITUTION_LENGTH`] residues with exactly one residue substituted,
    /// instead of as it is.
    #[serde(default = "default_one_substitution")]
    one_substitution: Flag,
    #[serde(default = "default_cutoff")]
    cutoff: usize,
    #[serde(default = "default_report_taxa")]
    report_taxa: Flag,
    #[serde(default = "default_report_taxa_fa")]
    report_taxa_fa: Flag,
    #[serde(default = "default_validate_taxa")]
    validate_taxa: Flag,
    filter: Option<Filter>
}

#[derive(Deserialize)]
pub enum Filter {
    #[serde(rename = "taxa")]
    Taxa(HashSet<u32>),
    #[serde(rename = "proteomes")]
    Proteomes(HashSet<String>),
    #[serde(rename = "proteins")]
    Proteins(HashSet<String>)
}

#[derive(Serialize)]
pub struct DataItem {
    sequence: String,
    cutoff_used: bool,
    lca: Option<u32>,
    lineage: Vec<Option<i32>>,
    fa: FunctionalAggregation,
    #[serde(skip_serializing_if = "Option::is_none")]
    taxa: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    taxa_fa: Option<Vec<TaxaAnnotations>>,
    crap_filtered: bool
}

#[derive(Serialize)]
pub struct Data {
    peptides: Vec<DataItem>
}

async fn handler(
    State(AppState { index, datastore, .. }): State<AppState>,
    Parameters {
        peptides,
        equate_il: Flag(equate_il),
        tryptic: Flag(tryptic),
        one_substitution: Flag(one_substitution),
        cutoff,
        report_taxa: Flag(report_taxa),
        report_taxa_fa: Flag(report_taxa_fa),
        validate_taxa: Flag(validate_taxa),
        filter
    }: Parameters
) -> Result<Data, ApiError> {
    if peptides.is_empty() {
        return Ok(Data { peptides: Vec::new() });
    }

    // Sanitising folds case and trims, so it has to run before anything deduplicates.
    let mut peptides = distinct_peptides(&sanitize_peptides(peptides));
    if one_substitution {
        peptides.retain(|peptide| peptide.len() >= MIN_ONE_SUBSTITUTION_LENGTH);
    }

    let taxon_store = datastore.taxon_store();
    let lineage_store = datastore.lineage_store();
    let proteome_store = datastore.reference_proteome_store();

    let filter_proteins: Box<dyn UniprotFilter> = match filter {
        Some(Filter::Taxa(taxa)) => {
            if taxa.contains(&1) {
                Box::new(EmptyFilter::new())
            } else {
                Box::new(TaxaFilter::new(taxa, lineage_store))
            }
        }
        Some(Filter::Proteomes(proteomes)) => Box::new(ProteomeFilter::new(proteomes, proteome_store).await.unwrap()),
        Some(Filter::Proteins(proteins)) => Box::new(ProteinFilter::new(proteins)),
        None => Box::new(EmptyFilter::new())
    };

    let crap_filter = CrapFilter::new();

    // Built before the search only so a failure to construct the filters costs nothing; the
    // results may safely be held across an `.await`. `block_in_place` does require a
    // multi-threaded runtime, so a `#[tokio::test]` covering this handler needs
    // `flavor = "multi_thread"`.
    let search = if one_substitution { Index::analyse_one_substitution } else { Index::analyse };
    let result = tokio::task::block_in_place(|| search(&index, &peptides, equate_il, tryptic, Some(cutoff)));

    Ok(Data {
        peptides: result
            .into_iter()
            .filter_map(|SearchResult { proteins, sequence, cutoff_used }| {
                let filtered_proteins: Vec<ProteinInfo> =
                    proteins.into_iter().filter(|protein| filter_proteins.filter(protein)).collect();

                if filtered_proteins.is_empty() {
                    return None;
                }

                let crap_filtered = filtered_proteins.iter().any(|p| crap_filter.filter(p));

                let taxa: Vec<u32> = filtered_proteins.iter().map(|protein| protein.taxon).unique().collect();

                let lca = calculate_lca(taxa.iter().copied(), taxon_store, lineage_store, validate_taxa);
                let lineage = get_lineage_array(lca as u32, lineage_store);

                let fa = calculate_fa(&filtered_proteins);
                let taxa_fa = if report_taxa_fa { Some(calculate_taxa_fa(&filtered_proteins, &fa)) } else { None };

                Some(DataItem {
                    sequence: sequence.to_string(),
                    cutoff_used,
                    lca: Some(lca as u32),
                    lineage,
                    fa,
                    taxa: if report_taxa { Some(taxa) } else { None },
                    taxa_fa,
                    crap_filtered
                })
            })
            .collect()
    })
}

generate_handlers!(
    async fn json_handler(
        state=> State<AppState>,
        params => Parameters
    ) -> Result<Json<Data>, ApiError> {
        Ok(Json(handler(state, params).await?))
    }
);
