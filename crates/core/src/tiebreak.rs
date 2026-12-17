//! Départage par groupes d'équipes à égalité, partagé entre le classement de saison et le classement suisse.

/// Scinde chaque groupe (≥ 2 équipes) en sous-groupes par clé décroissante ; ordre des groupes conservé.
pub fn refine<T: Clone + PartialEq>(groups: Vec<Vec<T>>, key: impl Fn(&T, &[T]) -> i64) -> Vec<Vec<T>> {
    groups
        .into_iter()
        .flat_map(|g| {
            if g.len() < 2 {
                return vec![g];
            }
            // Ordre d'apparition conservé dans chaque sous-groupe, sous-groupes par clé décroissante.
            let mut by_key: Vec<(i64, Vec<T>)> = vec![];
            for id in &g {
                let k = key(id, &g);
                match by_key.iter_mut().find(|(x, _)| *x == k) {
                    Some((_, ids)) => ids.push(id.clone()),
                    None => by_key.push((k, vec![id.clone()])),
                }
            }
            by_key.sort_by_key(|x| std::cmp::Reverse(x.0));
            by_key.into_iter().map(|(_, ids)| ids).collect()
        })
        .collect()
}

/// Chaque scission change les groupes : on réapplique le critère jusqu'à stabilité.
pub fn until_stable<T: Clone + PartialEq>(mut groups: Vec<Vec<T>>, key: impl Fn(&T, &[T]) -> i64) -> Vec<Vec<T>> {
    loop {
        let n = groups.len();
        groups = refine(groups, &key);
        if groups.len() == n {
            return groups;
        }
    }
}
