use std::collections::{BTreeMap, HashMap, HashSet};

use index::{
    ProteinInfo,
    fa_compression::algorithm1::{decode, decode_into}
};
use itertools::Itertools;
use serde::{Serialize, Serializer};

/// A struct that represents the functional annotations once aggregated
#[derive(Debug, Serialize)]
pub struct FunctionalAggregation {
    /// A HashMap representing how many GO, EC and IPR terms were found
    #[serde(serialize_with = "in_key_order")]
    pub counts: HashMap<String, usize>,
    /// A HashMap representing how often a certain functional annotation was found
    #[serde(serialize_with = "in_key_order")]
    pub data: HashMap<String, u32>
}

/// Writes a map in key order, which is what the positions in [`TaxaAnnotations`] count.
fn in_key_order<S, V>(map: &HashMap<String, V>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    V: Serialize
{
    map.iter().collect::<BTreeMap<_, _>>().serialize(serializer)
}

pub fn calculate_fa(proteins: &[ProteinInfo]) -> FunctionalAggregation {
    // Keep track of the proteins that have any annotation
    let mut proteins_with_annotations: HashSet<&str> = HashSet::new();

    // Keep track of the proteins that have a certain annotation
    let mut proteins_with_ec: HashSet<&str> = HashSet::new();
    let mut proteins_with_go: HashSet<&str> = HashSet::new();
    let mut proteins_with_ipr: HashSet<&str> = HashSet::new();

    // Keep track of the counts of the different annotations
    let mut data: HashMap<String, u32> = HashMap::new();

    // Reused across proteins. `decode_into` appends, so this has to be cleared every iteration
    // or annotations leak from one protein into the next and every count inflates.
    let mut annotations = String::new();

    for protein in proteins.iter() {
        // The index hands back the annotations still encoded, so this is where they are decoded —
        // after the caller's filters have run, rather than for every hit the index examined.
        annotations.clear();
        decode_into(protein.annotations, &mut annotations);

        for annotation in annotations.split(';') {
            // A protein with no annotations decodes to "", which splits into one empty segment.
            // Skipping it here is what lets the map never hold an empty key in the first place.
            if annotation.is_empty() {
                continue;
            }

            match annotation.chars().next() {
                Some('E') => {
                    proteins_with_ec.insert(protein.uniprot_accession);
                    proteins_with_annotations.insert(protein.uniprot_accession);
                }
                Some('G') => {
                    proteins_with_go.insert(protein.uniprot_accession);
                    proteins_with_annotations.insert(protein.uniprot_accession);
                }
                Some('I') => {
                    proteins_with_ipr.insert(protein.uniprot_accession);
                    proteins_with_annotations.insert(protein.uniprot_accession);
                }
                _ => {}
            };

            // Allocating only for a term not seen yet: `entry` would need an owned key on every
            // occurrence, and the same handful of terms recur across the whole result set.
            match data.get_mut(annotation) {
                Some(count) => *count += 1,
                None => {
                    data.insert(annotation.to_string(), 1);
                }
            }
        }
    }

    let mut counts: HashMap<String, usize> = HashMap::new();
    counts.insert("all".to_string(), proteins_with_annotations.len());
    counts.insert("EC".to_string(), proteins_with_ec.len());
    counts.insert("GO".to_string(), proteins_with_go.len());
    counts.insert("IPR".to_string(), proteins_with_ipr.len());

    FunctionalAggregation { counts, data }
}

/// Taxa whose proteins have the same functional annotations
#[derive(Debug, Serialize)]
pub struct TaxaAnnotations {
    pub taxa: Vec<u32>,
    /// Positions in [`FunctionalAggregation::data`], in the order in which it is written. The same few annotations
    /// recur in most entries, and as text they would make the response a lot larger.
    pub annotations: Vec<usize>
}

/// Links every taxon to the annotations of its proteins, which `fa` counts over all taxa.
///
/// Taxa with the same annotations share an entry.
pub fn calculate_taxa_fa(proteins: &[ProteinInfo], fa: &FunctionalAggregation) -> Vec<TaxaAnnotations> {
    let positions: Vec<&str> = fa.data.keys().map(String::as_str).sorted_unstable().collect();

    // Many proteins of a peptide have the same list of annotations, so each list is decoded once.
    let mut lists: HashMap<&[u8], Vec<usize>> = HashMap::new();
    let mut per_taxon: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for protein in proteins {
        let list = lists.entry(protein.annotations).or_insert_with(|| {
            let annotations = decode(protein.annotations);
            annotations.split(';').filter_map(|annotation| positions.binary_search(&annotation).ok()).collect()
        });
        per_taxon.entry(protein.taxon).or_default().extend(list.iter());
    }

    let mut taxa_per_set: BTreeMap<Vec<usize>, Vec<u32>> = BTreeMap::new();
    for (taxon, mut annotations) in per_taxon {
        annotations.sort_unstable();
        annotations.dedup();
        taxa_per_set.entry(annotations).or_default().push(taxon);
    }

    taxa_per_set.into_iter().map(|(annotations, taxa)| TaxaAnnotations { taxa, annotations }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(annotations: &str) -> Vec<u8> {
        index::fa_compression::algorithm1::encode(annotations)
    }

    fn protein<'a>(accession: &'a str, annotations: &'a [u8]) -> ProteinInfo<'a> {
        ProteinInfo { taxon: 1, uniprot_accession: accession, annotations }
    }

    #[test]
    fn counts_proteins_while_data_counts_occurrences() {
        let (a, b, c) = (encoded("GO:0001;EC:1.1.1.1"), encoded("GO:0001;IPR:IPR001"), encoded(""));
        let proteins = [protein("P1", &a), protein("P2", &b), protein("P3", &c)];

        let fa = calculate_fa(&proteins);

        assert_eq!(fa.data.get("GO:0001"), Some(&2));
        assert_eq!(fa.data.get("EC:1.1.1.1"), Some(&1));
        assert_eq!(fa.data.get("IPR:IPR001"), Some(&1));

        assert_eq!(fa.counts.get("all"), Some(&2));
        assert_eq!(fa.counts.get("EC"), Some(&1));
        assert_eq!(fa.counts.get("GO"), Some(&2));
        assert_eq!(fa.counts.get("IPR"), Some(&1));
    }

    /// A protein carrying no annotations must not leave an empty key behind.
    #[test]
    fn the_empty_annotation_is_not_reported() {
        let none = encoded("");
        let fa = calculate_fa(&[protein("P1", &none)]);

        assert!(!fa.data.contains_key(""));
        assert_eq!(fa.counts.get("all"), Some(&0));
    }

    /// `counts` is per protein and `data` is per occurrence, so two entries for one accession
    /// count once in the first and twice in the second.
    #[test]
    fn one_accession_twice_counts_as_one_protein() {
        let go = encoded("GO:0001");
        let fa = calculate_fa(&[protein("P1", &go), protein("P1", &go)]);

        assert_eq!(fa.counts.get("all"), Some(&1));
        assert_eq!(fa.counts.get("GO"), Some(&1));
        assert_eq!(fa.data.get("GO:0001"), Some(&2));
    }

    /// `mpa/pept2data` serialises both maps as they stand, so their key order is part of the
    /// response body.
    #[test]
    fn the_maps_serialise_in_key_order() {
        let (a, b) = (encoded("GO:0002;EC:1.1.1.1"), encoded("GO:0001"));
        let fa = calculate_fa(&[protein("P1", &a), protein("P2", &b)]);

        let json = serde_json::to_string(&fa).expect("serialisable");

        assert!(json.contains(r#""counts":{"EC":1,"GO":2,"IPR":0,"all":2}"#), "{json}");
        assert!(json.contains(r#""data":{"EC:1.1.1.1":1,"GO:0001":1,"GO:0002":1}"#), "{json}");
    }

    #[test]
    fn no_proteins_reports_zero_rather_than_nothing() {
        let fa = calculate_fa(&[]);

        assert_eq!(fa.counts.get("all"), Some(&0));
        assert_eq!(fa.counts.get("EC"), Some(&0));
        assert_eq!(fa.counts.get("GO"), Some(&0));
        assert_eq!(fa.counts.get("IPR"), Some(&0));
        assert!(fa.data.is_empty());
    }

    /// Taxon 8 has in three proteins, one annotation twice, what taxon 5 has in one, so they share
    /// an entry. Taxon 3 has nothing, which is an entry too: every taxon is in the answer once.
    ///
    /// Compared as text, because a position counts the keys of `data` as they are written.
    #[test]
    fn taxa_with_the_same_annotations_share_an_entry() {
        let (ec, go) = (encoded("EC:1.1.1.1"), encoded("GO:0001"));
        let (both, none) = (encoded("GO:0001;EC:1.1.1.1"), encoded(""));
        let proteins = [(8, &go), (3, &none), (8, &ec), (8, &go), (5, &both), (9, &go)]
            .map(|(taxon, annotations)| ProteinInfo { taxon, ..protein("P1", annotations) });

        let fa = calculate_fa(&proteins);
        let json = serde_json::to_string(&(&fa, calculate_taxa_fa(&proteins, &fa))).expect("serialisable");

        let entries =
            r#"[{"taxa":[3],"annotations":[]},{"taxa":[5,8],"annotations":[0,1]},{"taxa":[9],"annotations":[1]}]"#;
        assert!(json.contains(r#""data":{"EC:1.1.1.1":2,"GO:0001":4}"#), "{json}");
        assert!(json.contains(entries), "{json}");
    }
}
