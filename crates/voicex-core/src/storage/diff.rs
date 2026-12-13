use unicode_segmentation::UnicodeSegmentation;

// Deterministic work/memory limit. Results never depend on elapsed wall time.
const MAX_CELLS: usize = 1_000_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetEdits {
    pub insertions: usize,
    pub deletions: usize,
    pub substitutions: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffError {
    BudgetExceeded,
}

/// Manual edit metadata needs only the counts, without a range map.
pub fn analyze(before: &str, after: &str) -> Result<NetEdits, DiffError> {
    let a: Vec<_> = before.graphemes(true).collect();
    let b: Vec<_> = after.graphemes(true).collect();
    if before.encode_utf16().count() > 16_384 || after.encode_utf16().count() > 16_384 {
        return Err(DiffError::BudgetExceeded);
    }
    let mut counts = NetEdits::default();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(a.len().min(b.len()) - prefix)
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let width = b.len() + 1;
    let cells = (a.len() + 1)
        .checked_mul(width)
        .filter(|n| *n <= MAX_CELLS)
        .ok_or(DiffError::BudgetExceeded)?;
    let mut costs = vec![0usize; cells];
    for i in 0..=a.len() {
        costs[i * width] = i;
    }
    for (j, cost) in costs[..width].iter_mut().enumerate() {
        *cost = j;
    }
    for i in 1..=a.len() {
        for j in 1..width {
            costs[i * width + j] = (costs[(i - 1) * width + j - 1]
                + usize::from(a[i - 1] != b[j - 1]))
            .min(costs[(i - 1) * width + j] + 1)
            .min(costs[i * width + j - 1] + 1);
        }
    }
    let (mut i, mut j) = (a.len(), b.len());
    while i > 0 || j > 0 {
        let equal = i > 0
            && j > 0
            && a[i - 1] == b[j - 1]
            && costs[i * width + j] == costs[(i - 1) * width + j - 1];
        if equal || (i > 0 && j > 0 && costs[i * width + j] == costs[(i - 1) * width + j - 1] + 1) {
            if !equal {
                counts.substitutions += 1;
            }
            i -= 1;
            j -= 1;
        } else if i > 0 && costs[i * width + j] == costs[(i - 1) * width + j] + 1 {
            counts.deletions += 1;
            i -= 1;
        } else {
            counts.insertions += 1;
            j -= 1;
        }
    }
    Ok(counts)
}
