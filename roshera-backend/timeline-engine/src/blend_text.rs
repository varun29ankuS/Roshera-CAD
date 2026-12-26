//! Reads back the text a blend step records of how it was made: what `{:?}`
//! prints for the kernel's [`FilletType`] and [`ChamferType`].
//!
//! Strict: a text is read only if what was read prints as that very text.

use geometry_engine::operations::blend_graph::{BlendRadius, EdgeFilletProfile};
use geometry_engine::operations::chamfer::ChamferType;
use geometry_engine::operations::fillet::FilletType;
use geometry_engine::primitives::edge::EdgeId;

/// The radii a fillet was made with. Edges have the ids they had then.
pub(crate) fn fillet(text: &str) -> Option<FilletType> {
    let mut r = Reader(text);
    let (read, printed) = match r.name()? {
        "PerEdgeConstant" => {
            let list = r.list(|r| r.pair(Reader::id, Reader::size))?;
            let printed = format!("PerEdgeConstant({list:?})");
            (FilletType::PerEdgeConstant(one_each(list)?), printed)
        }
        // For a few hours of 2026-05-19 a radius stood here without `Radius(..)`.
        "PerEdgeProfile" => match Reader(r.0).list(|r| r.pair(Reader::id, Reader::radius)) {
            Some(list) => {
                let printed = format!("PerEdgeProfile({list:?})");
                let list = list
                    .into_iter()
                    .map(|(e, b)| (e, EdgeFilletProfile::Radius(b)))
                    .collect();
                (FilletType::PerEdgeProfile(one_each(list)?), printed)
            }
            None => {
                let list = r.list(|r| r.pair(Reader::id, Reader::profile))?;
                let printed = format!("PerEdgeProfile({list:?})");
                (FilletType::PerEdgeProfile(one_each(list)?), printed)
            }
        },
        name => {
            let read = match name {
                "Constant" => FilletType::Constant(r.size()?),
                "Chord" => FilletType::Chord(r.size()?),
                "Variable" => {
                    let start = r.size()?;
                    r.eat(", ")?;
                    FilletType::Variable(start, r.size()?)
                }
                "VariableStations" => {
                    FilletType::VariableStations(r.list(|r| r.pair(Reader::size, Reader::size))?)
                }
                _ => return None,
            };
            let printed = format!("{read:?}");
            (read, printed)
        }
    };
    (printed == text).then_some(read)
}

/// The sort and sizes a chamfer was made with.
pub(crate) fn chamfer(text: &str) -> Option<ChamferType> {
    let mut r = Reader(text);
    let name = r.name()?;
    let first = r.size()?;
    let read = match name {
        "EqualDistance" => ChamferType::EqualDistance(first),
        "Angle" => ChamferType::Angle(first),
        _ => {
            r.eat(", ")?;
            let second = r.size()?;
            match name {
                "TwoDistances" => ChamferType::TwoDistances(first, second),
                "DistanceAngle" => ChamferType::DistanceAngle(first, second),
                _ => return None,
            }
        }
    };
    (format!("{read:?}") == text).then_some(read)
}

/// The list as a map, if no edge is in it twice.
fn one_each<T>(list: Vec<(EdgeId, T)>) -> Option<std::collections::HashMap<EdgeId, T>> {
    let n = list.len();
    let map: std::collections::HashMap<_, _> = list.into_iter().collect();
    (map.len() == n).then_some(map)
}

/// What is left to read.
struct Reader<'a>(&'a str);

impl<'a> Reader<'a> {
    fn eat(&mut self, what: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(what)?;
        Some(())
    }

    /// `Name(`
    fn name(&mut self) -> Option<&'a str> {
        let (name, rest) = self.0.split_once('(')?;
        self.0 = rest;
        Some(name)
    }

    fn number(&mut self) -> &'a str {
        let end = self
            .0
            .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e')))
            .unwrap_or(self.0.len());
        let (number, rest) = self.0.split_at(end);
        self.0 = rest;
        number
    }

    fn size(&mut self) -> Option<f64> {
        self.number().parse().ok().filter(|x: &f64| x.is_finite())
    }

    fn id(&mut self) -> Option<EdgeId> {
        self.number().parse().ok()
    }

    /// `(a, b)`
    fn pair<A, B>(
        &mut self,
        a: impl Fn(&mut Self) -> Option<A>,
        b: impl Fn(&mut Self) -> Option<B>,
    ) -> Option<(A, B)> {
        self.eat("(")?;
        let first = a(self)?;
        self.eat(", ")?;
        let second = b(self)?;
        self.eat(")")?;
        Some((first, second))
    }

    /// `[x, x, x]`
    fn list<T>(&mut self, item: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        self.eat("[")?;
        let mut out = Vec::new();
        loop {
            out.push(item(self)?);
            if self.eat("]").is_some() {
                return Some(out);
            }
            self.eat(", ")?;
        }
    }

    fn radius(&mut self) -> Option<BlendRadius> {
        if self.eat("Linear { start: ").is_some() {
            let start = self.size()?;
            self.eat(", end: ")?;
            let end = self.size()?;
            self.eat(" }")?;
            return Some(BlendRadius::Linear { start, end });
        }
        let read = match self.name()? {
            "Constant" => BlendRadius::Constant(self.size()?),
            "Variable" => BlendRadius::Variable(self.list(|r| r.pair(Reader::size, Reader::size))?),
            _ => return None,
        };
        self.eat(")")?;
        Some(read)
    }

    fn profile(&mut self) -> Option<EdgeFilletProfile> {
        let read = match self.name()? {
            "Radius" => EdgeFilletProfile::Radius(self.radius()?),
            "Chord" => EdgeFilletProfile::Chord(self.size()?),
            _ => return None,
        };
        self.eat(")")?;
        Some(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_kernel_prints_is_read_and_nothing_else() {
        let linear = BlendRadius::Linear {
            start: 1.0,
            end: 1e-7,
        };
        let stations = BlendRadius::Variable(vec![(0.0, 0.1), (1.0, 3e20)]);
        for made in [
            FilletType::Constant(0.1 + 0.2),
            FilletType::Variable(1.0, 3.0),
            FilletType::VariableStations(vec![(0.0, 1.0), (0.25, 2.0), (1.0, 1e-9)]),
            FilletType::PerEdgeConstant([(9, 2.0), (3, 1.5)].into()),
            FilletType::PerEdgeProfile(
                [
                    (1, EdgeFilletProfile::Radius(BlendRadius::Constant(2.0))),
                    (2, EdgeFilletProfile::Radius(linear)),
                    (30, EdgeFilletProfile::Radius(stations)),
                    (4, EdgeFilletProfile::Chord(0.5)),
                ]
                .into(),
            ),
            FilletType::Chord(2.5),
        ] {
            let text = format!("{made:?}");
            let read = fillet(&text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(format!("{read:?}"), text);
        }
        // As printed before each radius was wrapped in `Radius(..)`.
        let old =
            fillet("PerEdgeProfile([(1, Constant(2.0)), (2, Linear { start: 1.0, end: 2.0 })])");
        assert_eq!(
            format!("{:?}", old.unwrap()),
            "PerEdgeProfile([(1, Radius(Constant(2.0))), (2, Radius(Linear { start: 1.0, end: 2.0 }))])"
        );
        for bad in [
            "",
            "Constant(2)",
            "Constant(2.0",
            "Constant(2.0) ",
            "Constant(NaN)",
            "Constant(1e999)",
            "Variable(1.0,2.0)",
            "PerEdgeConstant([])",
            "PerEdgeConstant([(1, 2.0), (1, 2.0)])",
            "PerEdgeConstant([(-1, 2.0)])",
            "PerEdgeConstant([(1, 2.0), (2, 2.0)]) and more",
            "PerEdgeProfile([(1, Constant(2.0)), (2, Chord(1.0))])",
            "Function(\"<function>\")",
        ] {
            assert!(fillet(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_chamfer_is_read_the_same_way() {
        for made in [
            ChamferType::EqualDistance(2.0),
            ChamferType::TwoDistances(1.0, 2.0),
            ChamferType::DistanceAngle(1.0, 0.5),
            ChamferType::Angle(0.7),
        ] {
            let text = format!("{made:?}");
            assert_eq!(format!("{:?}", chamfer(&text).unwrap()), text);
        }
        for bad in [
            "EqualDistance(2.0",
            "EqualDistance(1.0, 2.0)",
            "TwoDistances(1.0)",
            "Round(1.0)",
        ] {
            assert!(chamfer(bad).is_none(), "{bad}");
        }
    }
}
