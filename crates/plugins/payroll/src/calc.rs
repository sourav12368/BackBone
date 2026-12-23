//! The pure part of a pay run: evaluate a company's pay items for one person.
//!
//! Every amount is a whole number of minor units (pence, cents). Each item is evaluated with
//! the fixed-point evaluator and rounded half away from zero to a whole unit before it is
//! added, so the totals are sums of whole units and are exact to the penny.
use crate::formula::{Fixed, Formula};
use backbone_core::actions::ActionError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The name a formula uses to read the person's monthly salary.
pub const SALARY: &str = "salary";

/// A pay item as the calculation sees it.
#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub label: String,
    pub deduction: bool,
    pub formula: String,
}

/// One item's working for one person: the formula, what it read and what it gave.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Step {
    pub name: String,
    pub label: String,
    pub deduction: bool,
    pub formula: String,
    /// Each variable the formula reads with the value it had, in the formula's own notation.
    pub variables: Vec<(String, String)>,
    /// Whole minor units.
    pub result: i64,
}

/// A person's whole calculation. Sealed in storage; never printed.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Workings {
    pub salary: i64,
    pub steps: Vec<Step>,
    pub gross: i64,
    pub deductions: i64,
    pub net: i64,
}

impl std::fmt::Debug for Workings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Workings(..)")
    }
}

/// Whole minor units as `1234.56` (two minor digits, as for pounds and euros).
pub fn money(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// Evaluate `items` in order for one person. An item reads `salary`, an input, or an earlier
/// item. A missing input, an error in a formula, a negative result or a negative net pay is
/// `Invalid`: the run is never filled with a guess.
pub fn calculate(
    items: &[Item],
    salary: i64,
    inputs: &BTreeMap<String, i64>,
) -> Result<Workings, ActionError> {
    let mut results: BTreeMap<&str, Fixed> = BTreeMap::new();
    let mut steps = Vec::with_capacity(items.len());
    let (mut gross, mut deductions) = (0_i64, 0_i64);
    for item in items {
        let formula = Formula::parse(&item.formula).map_err(|_| ActionError::Invalid)?;
        let lookup = |name: &str| {
            if name == SALARY {
                Some(Fixed::from_whole(salary))
            } else if let Some(done) = results.get(name) {
                Some(*done)
            } else {
                inputs.get(name).map(|v| Fixed::from_whole(*v))
            }
        };
        let variables = formula
            .variables()
            .into_iter()
            .map(|name| {
                let value = lookup(&name).ok_or(ActionError::Invalid)?;
                Ok((name, value.to_string()))
            })
            .collect::<Result<Vec<_>, ActionError>>()?;
        let result = formula
            .eval(&lookup)
            .map_err(|_| ActionError::Invalid)?
            .to_whole()
            .filter(|r| *r >= 0)
            .ok_or(ActionError::Invalid)?;
        let total = if item.deduction {
            &mut deductions
        } else {
            &mut gross
        };
        *total = total.checked_add(result).ok_or(ActionError::Invalid)?;
        results.insert(&item.name, Fixed::from_whole(result));
        steps.push(Step {
            name: item.name.clone(),
            label: item.label.clone(),
            deduction: item.deduction,
            formula: item.formula.clone(),
            variables,
            result,
        });
    }
    let net = gross - deductions;
    if net < 0 {
        return Err(ActionError::Invalid);
    }
    Ok(Workings {
        salary,
        steps,
        gross,
        deductions,
        net,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, deduction: bool, formula: &str) -> Item {
        Item {
            name: name.into(),
            label: name.into(),
            deduction,
            formula: formula.into(),
        }
    }

    #[test]
    fn money_formats_minor_units() {
        assert_eq!(money(0), "0.00");
        assert_eq!(money(5), "0.05");
        assert_eq!(money(250050), "2500.50");
        assert_eq!(money(-1250), "-12.50");
    }

    #[test]
    fn rounds_each_item_to_whole_units_before_summing() {
        // 100.5 rounds half away from zero to 101, and the next item reads that whole 101.
        let items = [item("a", false, "201 / 2"), item("b", false, "a + 0.5")];
        let w = calculate(&items, 0, &BTreeMap::new()).unwrap();
        assert_eq!(w.steps[0].result, 101);
        assert_eq!(w.steps[1].result, 102);
        assert_eq!(w.gross, 203);
    }

    #[test]
    fn refuses_guesses() {
        let missing = [item("a", false, "hours * 2")];
        assert_eq!(
            calculate(&missing, 0, &BTreeMap::new()).unwrap_err(),
            ActionError::Invalid
        );
        let negative_net = [item("a", false, "10"), item("b", true, "11")];
        assert_eq!(
            calculate(&negative_net, 0, &BTreeMap::new()).unwrap_err(),
            ActionError::Invalid
        );
        let divide = [item("a", false, "1 / (salary - salary)")];
        assert_eq!(
            calculate(&divide, 5, &BTreeMap::new()).unwrap_err(),
            ActionError::Invalid
        );
    }
}
