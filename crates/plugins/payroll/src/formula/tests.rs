use super::*;

fn run(text: &str, vars: &[(&str, i64)]) -> Result<String, EvalError> {
    let formula = Formula::parse(text).unwrap();
    formula
        .eval(&|name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| Fixed::from_whole(*v))
        })
        .map(|v| v.to_string())
}

#[test]
fn arithmetic_follows_precedence_and_is_exact_in_decimals() {
    assert_eq!(run("2 + 3 * 4", &[]).unwrap(), "14");
    assert_eq!(run("(2 + 3) * 4", &[]).unwrap(), "20");
    assert_eq!(run("0.1 + 0.2", &[]).unwrap(), "0.3");
    assert_eq!(run("-3 - -2", &[]).unwrap(), "-1");
    assert_eq!(run("10 / 4", &[]).unwrap(), "2.5");
    assert_eq!(run("1 / 3", &[]).unwrap(), "0.333333");
    assert_eq!(run("2 / 3", &[]).unwrap(), "0.666667");
}

#[test]
fn rounding_is_half_away_from_zero_at_the_places_asked() {
    assert_eq!(run("round(2.5, 0)", &[]).unwrap(), "3");
    assert_eq!(run("round(-2.5, 0)", &[]).unwrap(), "-3");
    assert_eq!(run("round(2.4999, 0)", &[]).unwrap(), "2");
    assert_eq!(run("round(1.005, 2)", &[]).unwrap(), "1.01");
    assert_eq!(run("round(1.2345, 3)", &[]).unwrap(), "1.235");
    assert_eq!(run("round(1.2345, 6)", &[]).unwrap(), "1.2345");
    assert_eq!(run("round(1.5, 1.5)", &[]), Err(EvalError::BadPlaces));
    assert_eq!(run("round(1.5, 7)", &[]), Err(EvalError::BadPlaces));
    assert_eq!(run("round(1.5, -1)", &[]), Err(EvalError::BadPlaces));
}

#[test]
fn pay_in_minor_units_comes_out_to_the_penny() {
    // £2,500.00 basic; 20% income-style deduction; 8% pension of basic, rounded to pence.
    let vars = [("basic", 250_000), ("overtime_hours", 6)];
    assert_eq!(run("round(basic * 0.08, 0)", &vars).unwrap(), "20000");
    assert_eq!(run("round(basic * 0.2, 0)", &vars).unwrap(), "50000");
    assert_eq!(
        run(
            "basic + round(basic / 160 * 1.5 * overtime_hours, 0)",
            &vars
        )
        .unwrap(),
        "264063"
    );
    let odd = [("basic", 123_457)];
    assert_eq!(run("round(basic * 0.08, 0)", &odd).unwrap(), "9877"); // 9876.56
}

#[test]
fn min_max_and_if_choose_values_and_only_run_the_branch_taken() {
    let vars = [("basic", 100), ("cap", 80), ("zero", 0)];
    assert_eq!(run("min(basic, cap)", &vars).unwrap(), "80");
    assert_eq!(run("max(basic, cap, 150)", &vars).unwrap(), "150");
    assert_eq!(run("if(basic > cap, 1, 2)", &vars).unwrap(), "1");
    assert_eq!(run("if(basic == 99, 1, 2)", &vars).unwrap(), "2");
    assert_eq!(run("if(basic != 99, 1, 2)", &vars).unwrap(), "1");
    assert_eq!(run("if(zero, 1 / zero, 7)", &vars).unwrap(), "7");
    assert_eq!(run("if(basic >= 100, 5, 1 / zero)", &vars).unwrap(), "5");
}

#[test]
fn evaluation_failures_are_errors_not_guesses() {
    assert_eq!(run("1 / 0", &[]), Err(EvalError::DivideByZero));
    assert_eq!(
        run("bonus + 1", &[]),
        Err(EvalError::UnknownVariable("bonus".into()))
    );
    assert_eq!(
        run("999999999999 * 999999999999", &[]),
        Err(EvalError::Overflow)
    );
}

#[test]
fn variables_are_listed_once_and_sorted() {
    let f = Formula::parse("max(b, a) + a * if(c > 1, b, 2)").unwrap();
    assert_eq!(f.variables(), ["a", "b", "c"]);
    assert!(Formula::parse("1 + 2").unwrap().variables().is_empty());
}

#[test]
fn anything_outside_the_grammar_is_rejected_at_parse_time() {
    for bad in [
        "",
        "1 +",
        "(1 + 2",
        "1 + 2)",
        "1 2",
        "2 ^ 3",
        "10 % 3",
        "a && b",
        "a || b",
        "\"text\"",
        "'x'",
        "a.b",
        "1.2.3",
        "1.1234567",
        "sqrt(4)",
        "min(1)",
        "round(1)",
        "if(1, 2)",
        "min()",
        "Basic + 1",
        "a = 1",
        "a < b < c",
        "x; y",
        "import(x)",
        "1 + 2 // note",
        "a ? b : c",
        "[1]",
        "{a}",
    ] {
        assert!(Formula::parse(bad).is_err(), "should reject {bad:?}");
    }
}

#[test]
fn size_and_depth_are_bounded() {
    let long = format!("1{}", " + 1".repeat(200));
    assert_eq!(Formula::parse(&long), Err(ParseError::TooLong));
    let deep = format!("{}1{}", "(".repeat(40), ")".repeat(40));
    assert_eq!(Formula::parse(&deep), Err(ParseError::TooDeep));
    let negs = format!("{}1", "-".repeat(100));
    assert_eq!(Formula::parse(&negs), Err(ParseError::TooDeep));
    let name = "a".repeat(41);
    assert_eq!(Formula::parse(&name), Err(ParseError::NameTooLong));
    assert!(Formula::parse(&"a".repeat(40)).is_ok());
}

#[test]
fn whole_number_conversion_rounds_half_away_from_zero() {
    let f = Formula::parse("0.5").unwrap();
    assert_eq!(f.eval(&|_| None).unwrap().to_whole(), Some(1));
    let g = Formula::parse("-0.5").unwrap();
    assert_eq!(g.eval(&|_| None).unwrap().to_whole(), Some(-1));
    assert_eq!(Fixed::from_whole(42).to_whole(), Some(42));
}
