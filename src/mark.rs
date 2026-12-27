//! Une annotation ajoutée par l'utilisateur, et sa forme texte (journal SQLite et
//! échange avec le processus de rendu). Positions en points PDF depuis le haut gauche.

pub type P = (f32, f32);

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub id: String,
    pub page: usize,
    /// 0xRRGGBB
    pub color: u32,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Surlignage du texte entre deux points.
    Highlight { from: P, to: P },
    /// Trait à main levée ; `marker` : surligneur translucide.
    Ink { points: Vec<P>, width: f32, marker: bool },
    Text { at: P, size: P, font: f32, text: String },
}

impl Kind {
    pub fn pack(&self) -> String {
        match self {
            Kind::Highlight { from, to } => format!("H {} {} {} {}", from.0, from.1, to.0, to.1),
            Kind::Ink { points, width, marker } => {
                let mut s = format!("I {width} {}", u8::from(*marker));
                points.iter().for_each(|p| s += &format!(" {} {}", p.0, p.1));
                s
            }
            Kind::Text { at, size, font, text } => {
                format!("T {} {} {} {} {font}\n{text}", at.0, at.1, size.0, size.1)
            }
        }
    }

    pub fn unpack(s: &str) -> Option<Self> {
        let (head, text) = s.split_once('\n').unwrap_or((s, ""));
        let (name, rest) = head.split_once(' ')?;
        let n = rest.split(' ').map(|v| v.parse::<f32>().ok()).collect::<Option<Vec<f32>>>()?;
        if n.iter().any(|v| !v.is_finite()) {
            return None;
        }
        match (name, &n[..]) {
            ("H", [a, b, c, d]) => Some(Kind::Highlight { from: (*a, *b), to: (*c, *d) }),
            ("I", [width, marker, points @ ..]) if !points.is_empty() && points.len() % 2 == 0 => {
                Some(Kind::Ink {
                    points: points.chunks_exact(2).map(|c| (c[0], c[1])).collect(),
                    width: *width,
                    marker: *marker != 0.0,
                })
            }
            ("T", [x, y, w, h, font]) => {
                Some(Kind::Text { at: (*x, *y), size: (*w, *h), font: *font, text: text.into() })
            }
            _ => None,
        }
    }
}

const NEXT: char = '\u{1e}';

/// Plusieurs annotations d'une même page, en un seul message.
pub fn pack_all(marks: &[Mark]) -> String {
    let one = |m: &Mark| format!("{}\n{}\n{}", m.id, m.color, m.kind.pack().replace(NEXT, ""));
    marks.iter().map(one).collect::<Vec<_>>().join(&NEXT.to_string())
}

pub fn unpack_all(page: usize, s: &str) -> Option<Vec<Mark>> {
    s.split(NEXT)
        .map(|m| {
            let mut parts = m.splitn(3, '\n');
            let (id, color) = (parts.next()?.into(), parts.next()?.parse().ok()?);
            Some(Mark { id, page, color, kind: Kind::unpack(parts.next()?)? })
        })
        .collect()
}

/// Distance d'un point au segment [a, b].
pub fn distance(p: P, a: P, b: P) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx * dx + dy * dy;
    let t = if len == 0.0 { 0.0 } else { ((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len };
    let t = t.clamp(0.0, 1.0);
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// Adoucit un trait tracé à la souris, puis enlève les points inutiles.
pub fn smooth(raw: &[P]) -> Vec<P> {
    let mut v: Vec<P> = vec![];
    for p in raw {
        if v.last().is_none_or(|l| (l.0 - p.0).hypot(l.1 - p.1) > 0.3) {
            v.push(*p);
        }
    }
    if v.len() < 3 {
        return v;
    }
    // Tremblement au pixel près : moyenne avec les voisins.
    let old = v.clone();
    for i in 1..v.len() - 1 {
        let f = |a: f32, b: f32, c: f32| (a + 2.0 * b + c) / 4.0;
        v[i] = (f(old[i - 1].0, old[i].0, old[i + 1].0), f(old[i - 1].1, old[i].1, old[i + 1].1));
    }
    // Angles arrondis, extrémités gardées.
    for _ in 0..2 {
        let mut out = vec![v[0]];
        for w in v.windows(2) {
            let at = |t: f32| (w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t);
            out.extend([at(0.25), at(0.75)]);
        }
        out.push(v[v.len() - 1]);
        v = out;
    }
    simplify(&v, 0.05)
}

/// Ramer-Douglas-Peucker, sans récursion.
fn simplify(v: &[P], limit: f32) -> Vec<P> {
    let mut keep = vec![false; v.len()];
    (keep[0], keep[v.len() - 1]) = (true, true);
    let mut todo = vec![(0, v.len() - 1)];
    while let Some((a, b)) = todo.pop() {
        let far = (a + 1..b).map(|i| (i, distance(v[i], v[a], v[b]))).max_by(|x, y| x.1.total_cmp(&y.1));
        if let Some((i, d)) = far {
            if d > limit {
                keep[i] = true;
                todo.extend([(a, i), (i, b)]);
            }
        }
    }
    v.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_round_trip() {
        let kinds = [
            Kind::Highlight { from: (1.5, 2.25), to: (3.0, -4.0) },
            Kind::Ink { points: vec![(1.0, 2.0), (0.1, 0.3)], width: 2.5, marker: true },
            Kind::Ink { points: vec![(7.0, 8.0)], width: 1.0, marker: false },
            Kind::Text { at: (1.0, 2.0), size: (30.0, 14.0), font: 12.0, text: "Été\n\nœ €".into() },
        ];
        let marks: Vec<Mark> = kinds
            .into_iter()
            .enumerate()
            .map(|(i, kind)| Mark { id: format!("m{i}"), page: 4, color: 0xff8800, kind })
            .collect();
        assert_eq!(unpack_all(4, &pack_all(&marks)), Some(marks));
        for bad in ["", "I 2 0", "I 2 0 1", "H 1 2 3", "H 1 2 3 NaN", "Z 1"] {
            assert_eq!(Kind::unpack(bad), None, "{bad}");
        }
    }

    #[test]
    fn smoothing_keeps_shape() {
        let raw: Vec<P> = (0..60)
            .map(|i| {
                let a = i as f32 / 10.0;
                ((100.0 + 40.0 * a.cos()).round(), (100.0 + 40.0 * a.sin()).round())
            })
            .collect();
        let s = smooth(&raw);
        assert_eq!((s[0], s[s.len() - 1]), (raw[0], raw[59]));
        for p in &s {
            assert!(((p.0 - 100.0).hypot(p.1 - 100.0) - 40.0).abs() < 1.2, "{p:?}");
        }
        assert_eq!(smooth(&[(1.0, 1.0)]), [(1.0, 1.0)]);
        let line: Vec<P> = (0..50).map(|i| (i as f32, i as f32)).collect();
        assert_eq!(smooth(&line).len(), 2);
    }
}
