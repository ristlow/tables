use super::date;
use super::functions::FUNCTIONS;
use super::*;

/// Noon on Monday, 21 December 2026.
fn now() -> f64 {
    date::serial(2026, 12, 21) + 0.5
}

fn pos(a1: &str) -> Pos {
    parse::references(&format!("={a1}"))[0].0.rect().min
}

fn rect(a1: &str) -> Rect {
    parse::references(&format!("={a1}"))[0].0.rect()
}

fn sheet(cells: &[(&str, &str)]) -> Sheet {
    let mut s = Sheet::default();
    for (p, input) in cells {
        s.enter(pos(p), input);
    }
    s
}

fn calc(s: &Sheet) -> Calc {
    let mut c = Calc::default();
    c.run(s, now());
    c
}

fn shown(s: &Sheet, p: &str) -> String {
    calc(s).display(s, pos(p))
}

/// What a formula shows on its own, or beside a small table of data.
fn show(formula: &str) -> String {
    let s = sheet(&[
        ("A1", "Fruit"),
        ("B1", "Qty"),
        ("C1", "Price"),
        ("A2", "Apple"),
        ("B2", "3"),
        ("C2", "1.5"),
        ("A3", "Pear"),
        ("B3", "10"),
        ("C3", "2"),
        ("A4", "Apricot"),
        ("B4", "7"),
        ("C4", "0.25"),
        ("A5", "Plum"),
        ("C5", "4"),
        ("Z1", formula),
    ]);
    shown(&s, "Z1")
}

fn check(cases: &[(&str, &str)]) {
    let wrong: Vec<_> = cases
        .iter()
        .map(|(f, want)| (*f, *want, show(f)))
        .filter(|(_, want, got)| want != got)
        .collect();
    assert!(wrong.is_empty(), "(formula, expected, got): {wrong:#?}");
}

#[test]
fn spark_keeps_the_numbers_and_reads_as_blocks_in_text() {
    // Text and blanks in the range are left out, and errors come through.
    check(&[
        ("=SPARK(B1:B5)", "▁█▅"),
        ("=SPARK(A1:A5)", ""),
        ("=SPARK(2,2)", "▅▅"),
        ("=SPARK(B2:C2,1/0)", "#DIV/0!"),
        ("=SPARK(B2:B4)+1", "#VALUE!"),
        ("=IF(B2>1,SPARK(C2:C4),0)", "▆█▁"),
    ]);
    // A long run is thinned without losing its one spike or where it ends.
    let mut s = sheet(&[("B1", "=SPARK(A:A)")]);
    for r in 0..5000 {
        let n = match r {
            2503 => "90",
            4999 => "45",
            _ => "0",
        };
        s.enter(Pos::new(0, r), n);
    }
    let Value::Spark(ns) = calc(&s).value(pos("B1")) else {
        panic!("not a line");
    };
    assert!(ns.len() < 250 && ns.contains(&90.0), "{}", ns.len());
    assert_eq!(ns.last(), Some(&45.0));
}

#[test]
fn operators_follow_spreadsheet_precedence() {
    check(&[
        ("=1+2*3", "7"),
        ("=(1+2)*3", "9"),
        ("=-2^2", "4"),
        ("=2^3^2", "64"),
        ("=2^-1", "0.5"),
        ("=10-4-3", "3"),
        ("=50%*8", "4"),
        ("=1+2&3+4", "37"),
        ("=1&2=\"12\"", "TRUE"),
        ("=0.1+0.2=0.3", "TRUE"),
        ("=0.1+0.2", "0.3"),
        ("=\"a\"=\"A\"", "TRUE"),
        ("=\"say \"\"hi\"\"\"", "say \"hi\""),
        ("=1/3", "0.3333333333"),
        ("=B2<>B3", "TRUE"),
        ("=\"5\"+1", "6"),
    ]);
}

#[test]
fn errors_name_what_went_wrong() {
    check(&[
        ("=1/0", "#DIV/0!"),
        ("=A2+1", "#VALUE!"),
        ("=NOPE(1)", "#NAME?"),
        ("=nope", "#NAME?"),
        ("=SQRT(-1)", "#NUM!"),
        ("=1+", "#ERROR!"),
        ("=SUM(1,2", "#ERROR!"),
        ("=SUM(1/0,2)", "#DIV/0!"),
        ("=IFERROR(1/0,\"none\")", "none"),
        ("=VLOOKUP(\"Kiwi\",A2:C5,2,FALSE)", "#N/A"),
        ("=VLOOKUP(\"Pear\",A2:C5,4,FALSE)", "#REF!"),
        ("=AVERAGE(D1:D9)", "#DIV/0!"),
    ]);
}

#[test]
fn functions_match_known_results() {
    check(&[
        ("=SUM(B2:B5)", "20"),
        ("=SUM(B:B)", "20"),
        ("=sum(b2:b4, 5)", "25"),
        ("=AVERAGE(B2:B5)", "6.666666667"),
        ("=COUNT(A1:C5)", "7"),
        ("=COUNTA(A1:C5)", "14"),
        ("=COUNTBLANK(A1:C5)", "1"),
        ("=MEDIAN(C2:C5)", "1.75"),
        ("=MODE(1,2,2,3,3)", "2"),
        ("=STDEV(2,4,4,4,5,5,7,9)", "2.138089935"),
        ("=LARGE(C2:C5,2)", "2"),
        ("=SMALL(C2:C5,2)", "1.5"),
        ("=RANK(7,B2:B5)", "2"),
        ("=SUMPRODUCT(B2:B5,C2:C5)", "26.25"),
        ("=COUNTIF(A2:A5,\"ap*\")", "2"),
        ("=COUNTIF(B2:B5,\">=7\")", "2"),
        ("=COUNTIF(B2:B5,\"\")", "1"),
        ("=SUMIF(A2:A5,\"Pear\",C2:C5)", "2"),
        ("=SUMIF(B2:B5,\">3\")", "17"),
        ("=SUMIFS(B2:B5,A2:A5,\"a*\",C2:C5,\"<1\")", "7"),
        ("=AVERAGEIF(B2:B5,\">3\",C2:C5)", "1.125"),
        ("=MAXIFS(C2:C5,B2:B5,\"<8\")", "1.5"),
        ("=ROUND(1.005,2)", "1.01"),
        ("=ROUND(-2.5,0)", "-3"),
        ("=ROUND(1234.5,-2)", "1200"),
        ("=ROUNDUP(3.141,2)", "3.15"),
        ("=ROUNDDOWN(-3.149,2)", "-3.14"),
        ("=ROUNDUP(1.1*3,1)", "3.3"),
        ("=CEILING(7,5)", "10"),
        ("=FLOOR(0.3,0.1)", "0.3"),
        ("=INT(-1.5)", "-2"),
        ("=MOD(-3,5)", "2"),
        ("=LOG10(1000)", "3"),
        ("=LOG(8,2)", "3"),
        ("=IF(B2>2,\"yes\",\"no\")", "yes"),
        ("=IF(B2>5,1)", "FALSE"),
        ("=IF(TRUE,,2)", "0"),
        ("=IFS(B2>5,\"a\",B2>1,\"b\")", "b"),
        ("=SWITCH(B2,1,\"x\",3,\"y\",\"z\")", "y"),
        ("=AND(B2>1,B3>1)", "TRUE"),
        ("=OR(B2>5,NOT(TRUE))", "FALSE"),
        ("=ISBLANK(B5)", "TRUE"),
        ("=VLOOKUP(\"pear\",A2:C5,3,FALSE)", "2"),
        ("=HLOOKUP(\"Qty\",A1:C5,3,FALSE)", "10"),
        ("=XLOOKUP(\"Plum\",A2:A5,C2:C5)", "4"),
        ("=XLOOKUP(\"Kiwi\",A2:A5,C2:C5,\"?\")", "?"),
        ("=INDEX(A2:C5,2,3)", "2"),
        ("=INDEX(C2:C5,MATCH(\"Apricot\",A2:A5,0))", "0.25"),
        ("=CHOOSE(2,\"a\",\"b\")", "b"),
        ("=ROW(B7)", "7"),
        ("=COLUMN()", "26"),
        ("=ROWS(A2:C5)*COLUMNS(A2:C5)", "12"),
        ("=CONCAT(A2,\" \",B2)", "Apple 3"),
        ("=TEXTJOIN(\", \",TRUE,A2:A5)", "Apple, Pear, Apricot, Plum"),
        ("=LEFT(A2,2)&RIGHT(A2,1)", "Ape"),
        ("=MID(\"abcdef\",2,3)", "bcd"),
        ("=LEN(\"café\")", "4"),
        ("=PROPER(\"o'neil and SONS\")", "O'Neil And Sons"),
        ("=TRIM(\"  a   b \")", "a b"),
        ("=SUBSTITUTE(\"a-b-c\",\"-\",\"+\")", "a+b+c"),
        ("=FIND(\"P\",\"apPle\")", "3"),
        ("=SEARCH(\"P\",\"apPle\",3)", "3"),
        ("=TEXT(1234.5,\"$#,##0.00\")", "$1,234.50"),
        ("=TEXT(0.256,\"0.0%\")", "25.6%"),
        ("=TEXT(7,\"000\")", "007"),
        (
            "=TEXT(DATE(2026,3,9),\"dddd, mmmm d, yyyy\")",
            "Monday, March 9, 2026",
        ),
        ("=REPT(\"ab\",3)", "ababab"),
        ("=REPT(\"ab\",99999999)", "#VALUE!"),
    ]);
}

#[test]
fn dates_are_serial_numbers() {
    assert_eq!(
        date::serial(1900, 3, 1),
        61.0,
        "the serial Excel and Sheets agree on"
    );
    assert_eq!(date::serial(2024, 2, 29), 45351.0);
    check(&[
        ("=TODAY()", "Dec 21, 2026"),
        ("=NOW()", "Dec 21, 2026 12:00 PM"),
        ("=DATE(2024,2,29)", "Feb 29, 2024"),
        ("=DATE(2025,14,1)", "Feb 1, 2026"),
        ("=EDATE(DATE(2024,1,31),1)", "Feb 29, 2024"),
        ("=EOMONTH(DATE(2023,1,15),1)", "Feb 28, 2023"),
        ("=DATE(2026,12,25)-TODAY()", "4"),
        ("=TODAY()+4", "Dec 25, 2026"),
        ("=WEEKDAY(TODAY())", "2"),
        ("=WEEKDAY(TODAY(),2)", "1"),
        ("=NETWORKDAYS(DATE(2026,12,21),DATE(2027,1,3))", "10"),
        ("=NETWORKDAYS(DATE(2026,12,19),DATE(2026,12,21))", "1"),
        ("=YEAR(TODAY())*100+MONTH(TODAY())", "202612"),
    ]);
}

#[test]
fn loan_functions_match_published_figures() {
    // A 30-year, $400,000 mortgage at 6.5%.
    check(&[
        ("=PMT(6.5%/12,360,400000)", "-$2,528.27"),
        ("=PMT(0,10,1000)", "-$100.00"),
        ("=FV(5%,10,-100)", "$1,257.79"),
        ("=PV(5%,10,-100)", "$772.17"),
        ("=NPV(10%,-10000,3000,4200,6800)", "$1,188.44"),
    ]);
}

#[test]
fn checkboxes_keep_independent_boolean_picks_when_copied_and_sorted() {
    use choices::Choice;
    use sheet::Picks;

    let mut s = sheet(&[("A1", "=CHECKBOX()"), ("B1", "=COUNTIF(A1:A3,TRUE)")]);
    let p = pos("A1");
    assert_eq!(calc(&s).checkbox(p), Some(false));
    let mut picks = Picks::default();
    picks.enter(&mut s, p, "true");
    assert!(picks.apply(&mut s, now()).is_ok());
    s.fill(rect("A1"), rect("A1:A2"));
    s.put(pos("A3"), s.cell(p).unwrap().clone());
    let mut picks = Picks::default();
    picks.pick(&mut s, pos("A2"), Choice::Bool(false));
    picks.enter(&mut s, pos("A3"), "");
    assert!(picks.apply(&mut s, now()).is_ok());
    assert_eq!(shown(&s, "B1"), "1");
    assert_eq!(calc(&s).value(p), Value::Bool(true));
    s.sort(&calc(&s).sort_order(rect("A1:A3"), 0, false));
    let last = pos("A3");
    assert_eq!(calc(&s).checkbox(last), Some(true));
    let mut picks = Picks::default();
    picks.enter(&mut s, last, "1");
    assert!(matches!(picks.apply(&mut s, now()), Err((_, _, None))));
    assert!(s.cell(last).unwrap().is_checkbox());
    s.enter(last, "=SELECT(TRUE,FALSE)");
    assert_eq!(calc(&s).value(last), Value::Empty);
    s.choose(last, Some(&Choice::Bool(true)));
    s.enter(last, "=CHECKBOX()");
    assert_eq!(calc(&s).checkbox(last), Some(false));
    check(&[
        ("=IF(FALSE,CHECKBOX(),1)", "#VALUE!"),
        ("=CHECKBOX(1)", "#VALUE!"),
    ]);
}

#[test]
fn color_and_bar_decorate_only_the_result() {
    let s = sheet(&[
        ("A1", "$112"),
        ("A2", r#"=COLOR(A1,"Blue")"#),
        (
            "B1",
            r##"=IFERROR(1/0,COLOR(BAR(A2,100),IF(A2>100,"#fe7200","Green")))"##,
        ),
        ("B2", "=B1*100"),
        ("B3", "=IF(TRUE,0,A1)"),
        (
            "C1",
            r#"=IFS(TRUE,SWITCH(2,2,CHOOSE(1,COLOR(BAR(3,2),"Pink"))))"#,
        ),
    ]);
    let c = calc(&s);
    assert_eq!(c.display(&s, pos("A2")), "$112.00");
    assert_eq!(c.tint(pos("A2")), Some(Tint::Blue));
    assert_eq!(c.bar(pos("B1")), Some(1.12));
    assert_eq!(c.display(&s, pos("B1")), "112%");
    assert_eq!(c.tint(pos("B1")).and_then(Tint::fixed), Some(0xfe7200));
    assert_eq!(c.display(&s, pos("B2")), "112");
    assert_eq!(c.tint(pos("B2")), None);
    assert_eq!(c.bar(pos("B2")), None);
    assert_eq!(c.display(&s, pos("B3")), "$0.00");
    assert_eq!(c.tint(pos("C1")), Some(Tint::Pink));
    assert_eq!(c.bar(pos("C1")), Some(1.5));
    check(&[
        ("=BAR(1,0)", "#DIV/0!"),
        ("=BAR(1)", "#VALUE!"),
        (r##"=COLOR(TRUE,"#123")"##, "#VALUE!"),
        ("=IF(FALSE,BAR(1,2),3)", "3"),
        (r#"=IF(FALSE,COLOR(BAR(1,2),"Green"),3)"#, "3"),
    ]);
}

#[test]
fn presentation_does_not_evaluate_volatile_branches_twice() {
    let draws = calc(&sheet(&[
        ("A1", "=RAND()"),
        ("A2", "=RAND()"),
        ("A3", "=RAND()"),
    ]));
    let s = sheet(&[
        (
            "A1",
            r#"=IF(RAND()<0.5,COLOR(RAND(),"Red"),COLOR(RAND(),"Blue"))"#,
        ),
        ("A2", "=RAND()"),
    ]);
    let c = calc(&s);
    let first = draws.value(pos("A1")).as_num().unwrap();
    assert_eq!(
        c.tint(pos("A1")),
        Some(if first < 0.5 { Tint::Red } else { Tint::Blue })
    );
    assert_eq!(c.value(pos("A1")), draws.value(pos("A2")));
    assert_eq!(c.value(pos("A2")), draws.value(pos("A3")));
}

#[test]
fn select_shares_colored_options_and_keeps_each_first_tint() {
    let mut s = sheet(&[
        ("A1", "Tea"),
        ("A2", r#"=COLOR("Coffee","Green")"#),
        ("A3", "Milk"),
        (
            "B1",
            r#"=SELECT(COLOR("Juice",IF($A$1="Tea","Blue","Red")),$A$1:$A$3,COLOR("Tea","Red"))"#,
        ),
    ]);
    s.restyle(rect("A1"), |st| st.fill = Some(Tint::Yellow));
    s.restyle(rect("A3"), |st| st.color = Some(Tint::Purple));
    s.fill(rect("B1"), rect("B1:B2"));
    s.choose(pos("B1"), Some(&"Coffee".into()));
    let c = calc(&s);
    let list = c.choices(pos("B1")).unwrap();
    assert!(std::rc::Rc::ptr_eq(
        &list.items,
        &c.choices(pos("B2")).unwrap().items
    ));
    assert_eq!(list.items.len(), 4);
    assert_eq!(
        [0, 1, 2, 3].map(|i| list.tint(i).unwrap()),
        [Tint::Blue, Tint::Yellow, Tint::Green, Tint::Purple]
    );
    assert_eq!(c.tint(pos("B1")), Some(Tint::Green));
    assert_eq!(c.tint(pos("B2")), None);
    assert_eq!(c.tint(pos("A1")), None);
    s.enter(pos("A2"), r#"=COLOR("Coffee","Orange")"#);
    assert_eq!(calc(&s).tint(pos("B1")), Some(Tint::Orange));
}

#[test]
fn conditional_color_overrides_a_formula_only_for_matching_numbers() {
    use sheet::{Comparison, Condition};
    let mut s = sheet(&[
        ("A1", "-1"),
        ("A2", r#"=COLOR(A1,"Blue")"#),
        ("A3", "'-1"),
        ("B1", "=SELECT(A1:A3)"),
    ]);
    let rule = Condition {
        comparison: Comparison::Less,
        value: 0.0,
        tint: Tint::Red,
    };
    s.restyle(rect("A1:A3"), |st| st.condition = Some(rule));
    let c = calc(&s);
    assert_eq!(c.tint(pos("A1")), Some(Tint::Red));
    assert_eq!(c.tint(pos("A2")), Some(Tint::Red));
    assert_eq!(c.tint(pos("A3")), None);
    assert_eq!(c.choices(pos("B1")).unwrap().tint(0), Some(Tint::Red));
    s.enter(pos("A1"), "1");
    assert_eq!(calc(&s).tint(pos("A2")), Some(Tint::Blue));
    let st = s.style(pos("A1"));
    assert_eq!(
        serde_json::from_str::<Style>(&serde_json::to_string(&st).unwrap()).unwrap(),
        st
    );
    assert_eq!(serde_json::to_string(&Style::default()).unwrap(), "{}");
}

#[test]
fn select_uses_the_chosen_value_and_keeps_a_missing_choice() {
    let mut s = sheet(&[
        ("A1", "Pear"),
        ("A2", "Apple"),
        ("A3", "Pear"),
        ("A4", "=\"\""),
        ("B1", "=SELECT(\"None\"; A1:A5; \"Apple\")"),
        ("C1", "=COUNTIF(B1:B5,\"Apple\")"),
        ("C2", "=ISBLANK(B1)"),
        ("C3", "=COUNTA(B1:B5)"),
        ("C4", "=COUNTBLANK(B1:B5)"),
    ]);
    let p = pos("B1");
    let c = calc(&s);
    let choices = c.choices(p).unwrap();
    assert_eq!(
        choices.items.iter().map(|v| v.label()).collect::<Vec<_>>(),
        ["None", "Pear", "Apple"]
    );
    assert_eq!(c.value(p), Value::Empty);
    assert_eq!(shown(&s, "C2"), "TRUE");
    assert_eq!(shown(&s, "C3"), "0");
    assert_eq!(shown(&s, "C4"), "5");
    s.choose(p, Some(&choices.items[2]));
    assert_eq!(shown(&s, "C1"), "1");
    assert_eq!(shown(&s, "C2"), "FALSE");
    s.enter(p, "=SELECT(A1:A5)");
    s.enter(pos("A1"), "Apple");
    s.enter(pos("A2"), "Pear");
    assert_eq!(calc(&s).choices(p).unwrap().selected, Some(0));
    s.enter(pos("A1"), "Orange");
    assert!(calc(&s).choices(p).unwrap().missing);
    assert_eq!(shown(&s, "B1"), "Apple");
    assert_eq!(shown(&s, "C1"), "1");
    s.enter(pos("A5"), "Apple");
    assert!(!calc(&s).choices(p).unwrap().missing);
    s.enter(p, "Plain");
    assert!(s.cell(p).unwrap().choice.is_none());
}

#[test]
fn select_reads_ranges_in_order_and_evaluates_each_rows_expressions() {
    let s = sheet(&[
        ("A1", "Tea"),
        ("A2", "=1/0"),
        ("A3", "Coffee"),
        ("B1", "Juice"),
        ("B2", "Water"),
        ("B3", " "),
        ("C1", "=SELECT(A1:B3,ROW())"),
        ("C2", "=SELECT(A1:B3,ROW())"),
        ("C3", "=SELECT(A1:B3)"),
        ("C4", "=SELECT(A1:B3)"),
    ]);
    let c = calc(&s);
    let list = |address| c.choices(pos(address)).unwrap().items.as_ref();
    assert_eq!(
        list("C1").iter().map(|v| v.label()).collect::<Vec<_>>(),
        ["Tea", "Juice", "Water", "Coffee", "1"]
    );
    assert_eq!(list("C2").last().unwrap().value(), Value::Num(2.0));
    assert!(std::ptr::eq(list("C3"), list("C4")));
    assert_eq!(s.sort_region(pos("C1")), Some(rect("A1:C4")));
}

#[test]
fn select_sorts_by_a_shared_list_and_keeps_stale_and_blank_picks_last() {
    let mut s = sheet(&[
        ("D1", "Todo"),
        ("D2", "In Progress"),
        ("D3", "Done"),
        ("D4", "Dropped"),
    ]);
    for r in 0..6 {
        let formula = if r == 1 {
            "=SELECT($D$1:$D$4)"
        } else {
            "=SELECT(D1:D4)"
        };
        s.enter(Pos::new(0, r), formula);
        s.enter(Pos::new(1, r), &r.to_string());
    }
    let c = calc(&s);
    let list = &c.choices(pos("A1")).unwrap().items;
    for (r, i) in [(0, 2), (1, 1), (2, 3), (4, 0), (5, 1)] {
        s.choose(Pos::new(0, r), Some(&list[i]));
    }
    s.enter(pos("D4"), "");
    let sorted = |s: &Sheet, desc| {
        let order = calc(s).sort_order(rect("A1:B6"), 0, desc);
        let mut copy = s.clone();
        copy.sort(&order);
        (0..6)
            .map(|r| copy.input(Pos::new(1, r)).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(sorted(&s, false), ["4", "1", "5", "0", "2", "3"]);
    assert_eq!(sorted(&s, true), ["0", "1", "5", "4", "2", "3"]);
    // A mix of lists or ordinary values falls back to the usual comparison.
    s.enter(pos("A6"), "=SELECT(\"In Progress\",\"Todo\",\"Done\")");
    assert_eq!(sorted(&s, false), ["0", "2", "1", "5", "4", "3"]);
    s.enter(pos("A6"), "Apple");
    assert_eq!(sorted(&s, false), ["5", "0", "2", "1", "4", "3"]);
}

#[test]
fn select_keeps_numbers_and_text_distinct_and_moves_with_its_row() {
    let mut s = sheet(&[
        ("A1", "2"),
        ("A2", "1"),
        ("A3", "3"),
        ("C1", "$12.50"),
        ("C2", "'007"),
        ("B1", "=SELECT($C$1:$C$2,7,TRUE)"),
        ("D1", "=SUM(B1:B3)"),
    ]);
    let p = pos("B1");
    let c = calc(&s);
    let items = &c.choices(p).unwrap().items;
    assert_eq!(items[1].value(), Value::text("007"));
    assert_eq!(items[2].value(), Value::Num(7.0));
    assert_eq!(items[3].value(), Value::Bool(true));
    s.fill(rect("B1"), rect("B1:B3"));
    s.choose(p, Some(&items[0]));
    assert_eq!(shown(&s, "D1"), "$12.50");
    assert_eq!(s.sort_region(pos("A1")), Some(rect("A1:D3")));
    s.sort(&calc(&s).sort_order(rect("A1:B3"), 0, false));
    assert_eq!(shown(&s, "B2"), "$12.50");
    assert_eq!(shown(&s, "B1"), "");
    s.splice(Splice {
        cols: true,
        at: 2,
        count: 1,
    });
    assert_eq!(s.input(pos("B2")), "=SELECT($D$1:$D$2,7,TRUE)");
    assert_eq!(shown(&s, "B2"), "$12.50");
    assert_eq!(show("=SELECT()"), "#VALUE!");
    assert_eq!(show("=SELECT(1E999)"), "#NUM!");
    assert_eq!(show("=SUM(SELECT(1,2))"), "#VALUE!");
    assert_eq!(shown(&sheet(&[("A1", "=SELECT(A:A)")]), "A1"), "#CIRC!");
}

#[test]
fn every_listed_function_is_implemented() {
    assert!(
        FUNCTIONS.windows(2).all(|w| w[0].name < w[1].name),
        "autocomplete lists are in order"
    );
    let missing: Vec<_> = FUNCTIONS
        .iter()
        .map(|f| f.name)
        .filter(|n| show(&format!("={n}(1,1,1)")) == "#NAME?")
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn typed_text_becomes_the_value_it_looks_like() {
    for (input, want) in [
        ("$1,200", "$1,200.00"),
        ("-$5.5", "-$5.50"),
        ("12.5%", "12.5%"),
        ("1,234.5", "1,234.5"),
        ("007", "7"),
        ("'007", "007"),
        ("1e3", "1000"),
        ("true", "TRUE"),
        ("2026-03-09", "Mar 9, 2026"),
        ("3/9/26", "Mar 9, 2026"),
        ("9 March 2026", "Mar 9, 2026"),
        ("2026-02-30", "2026-02-30"),
        ("1,2", "1,2"),
        ("inf", "inf"),
        ("555-1234", "555-1234"),
        ("12345678901", "12345678901"),
    ] {
        assert_eq!(
            shown(&sheet(&[("A1", input)]), "A1"),
            want,
            "typing {input:?}"
        );
    }
    let mut s = sheet(&[]);
    s.restyle(rect("A1"), |st| st.format = Format::Percent);
    s.enter(pos("A1"), "5");
    assert_eq!(
        shown(&s, "A1"),
        "5%",
        "a bare number in a percent cell is a percentage"
    );
    s.restyle(rect("B1"), |st| st.format = Format::Text);
    s.enter(pos("B1"), "00501");
    assert_eq!(
        shown(&s, "B1"),
        "00501",
        "a text cell keeps a zip code's zeros"
    );
}

#[test]
fn results_take_the_format_of_what_they_total() {
    let s = sheet(&[
        ("A1", "$10"),
        ("A2", "$30"),
        ("A3", "=SUM(A1:A2)"),
        ("A4", "=A3*10%"),
        ("A5", "=A1/A2"),
        ("A6", "=COUNT(A1:A2)"),
        ("B1", "2026-12-25"),
        ("B2", "=B1+7"),
        ("B3", "=B2-B1"),
    ]);
    assert_eq!(shown(&s, "A3"), "$40.00");
    assert_eq!(shown(&s, "A4"), "$4.00", "through another formula");
    assert_eq!(
        shown(&s, "A5"),
        "0.3333333333",
        "dollars over dollars is a ratio"
    );
    assert_eq!(shown(&s, "A6"), "2");
    assert_eq!(shown(&s, "B2"), "Jan 1, 2027");
    assert_eq!(shown(&s, "B3"), "7");
}

#[test]
fn circular_formulas_say_so_and_others_still_compute() {
    let s = sheet(&[
        ("A1", "=B1"),
        ("B1", "=C1+1"),
        ("C1", "=A1"),
        ("D1", "=D1"),
        ("E1", "=F1+G1"),
        ("F1", "=G1"),
        ("G1", "2"),
    ]);
    for p in ["A1", "B1", "C1", "D1"] {
        assert_eq!(shown(&s, p), "#CIRC!", "{p}");
    }
    assert_eq!(shown(&s, "E1"), "4", "two paths to one cell is not a loop");
}

#[test]
fn a_very_long_chain_of_formulas_computes() {
    let mut s = Sheet::default();
    s.enter(Pos::new(0, 0), "1");
    // Entered so that evaluation meets the far end first.
    for r in 1..20_000 {
        s.enter(Pos::new(0, r), &format!("=A{r}+1"));
    }
    s.enter(Pos::new(1, 0), "=A20000");
    assert_eq!(calc(&s).value(Pos::new(1, 0)), Value::Num(20_000.0));
    let nested = format!("={}1{}", "(".repeat(5000), ")".repeat(5000));
    assert_eq!(
        show(&nested),
        "#ERROR!",
        "absurd nesting is refused, not a crash"
    );
}

#[test]
fn copied_formulas_shift_only_relative_references() {
    let shift = |f: &str| parse::shift_input(f, 1, 2);
    assert_eq!(shift("=A1+$A1+A$1+$A$1"), "=B3+$A3+B$1+$A$1");
    assert_eq!(shift("=SUM(A1:B2, C:C, 3:3)"), "=SUM(B3:C4, D:D, 5:5)");
    assert_eq!(shift("=\"A1\"&LOG10(A1)"), "=\"A1\"&LOG10(B3)");
    assert_eq!(parse::shift_input("=A1+B5", -1, 0), "=#REF!+A5");
}

#[test]
fn formulas_follow_inserted_and_deleted_rows() {
    let base = sheet(&[
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "3"),
        ("A4", "4"),
        ("C1", "=SUM(A1:A4)"),
        ("C2", "=A3"),
        ("C3", "=SUM($A$2:A3)"),
        ("C4", "=SUM(A:A)"),
    ]);
    let edited = |at, count| {
        let mut s = base.clone();
        s.splice(Splice {
            cols: false,
            at,
            count,
        });
        s
    };
    let s = edited(1, 2);
    assert_eq!(s.input(pos("C1")), "=SUM(A1:A6)");
    assert_eq!(s.input(pos("C4")), "=A5");
    assert_eq!(shown(&s, "C1"), "10");

    let s = edited(2, -1);
    assert_eq!(s.input(pos("C1")), "=SUM(A1:A3)");
    assert_eq!(s.input(pos("C2")), "=#REF!");
    assert_eq!(s.input(pos("C3")), "=SUM(A:A)", "row 4 moved up");
    assert_eq!(shown(&s, "C1"), "7");

    let s = edited(1, -2);
    assert_eq!(s.input(pos("C1")), "=SUM(A1:A2)");
    let mut s = base.clone();
    s.splice(Splice {
        cols: false,
        at: 0,
        count: -2,
    });
    assert_eq!(
        s.input(pos("C1")),
        "=SUM($A$1:A1)",
        "a range losing its first rows starts at the cut"
    );

    let mut s = base;
    s.set_width(2, 200.0);
    s.splice(Splice {
        cols: true,
        at: 0,
        count: 1,
    });
    assert_eq!(s.input(pos("D1")), "=SUM(B1:B4)");
    assert_eq!(s.width(3), 200.0);
}

#[test]
fn sorting_moves_whole_rows_and_leaves_headers_and_totals() {
    let mut s = sheet(&[
        ("A1", "Item"),
        ("B1", "Cost"),
        ("C1", "With tax"),
        ("A2", "Tent"),
        ("B2", "300"),
        ("C2", "=B2*2"),
        ("A3", "Stove"),
        ("B3", "45"),
        ("C3", "=B3*2"),
        ("A4", "Lamp"),
        ("B4", "120"),
        ("C4", "=B4*2"),
        ("A5", "Total"),
        ("B5", "=SUM(B2:B4)"),
    ]);
    s.header = true;
    let region = s.sort_region(pos("B3")).unwrap();
    assert_eq!(region, rect("A2:C4"));
    assert_eq!(s.sort_region(pos("A2")), Some(region));
    assert_eq!(s.sort_region(pos("C4")), Some(region));
    assert_eq!(s.sort_within(rect("A1:C5")), Some(region));
    s.sort(&calc(&s).sort_order(region, 1, false));
    let col = |c: &str| {
        (2..=5)
            .map(|r| shown(&s, &format!("{c}{r}")))
            .collect::<Vec<_>>()
    };
    assert_eq!(col("A"), ["Stove", "Lamp", "Tent", "Total"]);
    assert_eq!(col("B"), ["45", "120", "300", "465"]);
    assert_eq!(col("C")[..3], ["90", "240", "600"]);
}

#[test]
fn running_totals_lookups_and_an_item_named_sum_are_data() {
    let mut s = sheet(&[
        ("A1", "First"),
        ("B1", "3"),
        ("C1", "=SUM(B$1:B1)"),
        ("A2", "Sum"),
        ("B2", "5"),
        ("C2", "=SUM(B$1:B2)"),
    ]);
    assert_eq!(s.sort_region(pos("A1")), Some(rect("A1:C2")));
    assert_eq!(s.sort_within(rect("A1:C2")), Some(rect("A1:C2")));

    s.enter(pos("A3"), "Last");
    s.enter(pos("B3"), "1");
    s.enter(pos("C3"), "=INDEX($B$1:$B$2,1)");
    assert_eq!(s.sort_region(pos("B1")), Some(rect("A1:C3")));
    assert_eq!(s.sort_within(rect("A1:C3")), Some(rect("A1:C3")));
    s.enter(pos("C3"), "=ROUND(AVERAGE(B1:B2),2)");
    assert_eq!(s.sort_region(pos("B1")), Some(rect("A1:C2")));
}

#[test]
fn filling_continues_sequences() {
    let filled = |cells: &[(&str, &str)], src: &str, dst: &str| {
        let mut s = sheet(cells);
        s.fill(rect(src), rect(dst));
        rect(dst)
            .iter()
            .map(|p| calc(&s).display(&s, p))
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(filled(&[("A1", "5")], "A1", "A1:A3"), "5 5 5");
    assert_eq!(
        filled(&[("A1", "1"), ("A2", "3")], "A1:A2", "A1:A4"),
        "1 3 5 7"
    );
    assert_eq!(
        filled(&[("A3", "1"), ("A4", "3")], "A3:A4", "A1:A4"),
        "-3 -1 1 3",
        "upward"
    );
    assert_eq!(
        filled(&[("A1", "Week 9")], "A1", "A1:C1"),
        "Week 9 Week 10 Week 11"
    );
    assert_eq!(filled(&[("A1", "Nov")], "A1", "A1:C1"), "Nov Dec Jan");
    assert_eq!(
        filled(&[("A1", "2026-12-31")], "A1", "A1:A2"),
        "Dec 31, 2026 Jan 1, 2027"
    );
    assert_eq!(
        filled(&[("A1", "x"), ("A2", "y")], "A1:A2", "A1:A5"),
        "x y x y x"
    );
    assert_eq!(
        filled(&[("A1", "2"), ("A2", "3"), ("B1", "=A1*10")], "B1", "B1:B2"),
        "20 30"
    );
}

#[test]
fn delimited_text_round_trips() {
    let rows = vec![
        vec!["a".to_string(), "b,\"c\"".into()],
        vec!["line\nbreak".into(), String::new()],
    ];
    assert_eq!(
        delimited::read(&delimited::write(rows.clone(), ','), ','),
        rows
    );
    assert_eq!(
        delimited::read("1\t2\r\n3\t4\r\n", '\t'),
        [["1", "2"], ["3", "4"]]
    );
    assert_eq!(delimited::read("5\" pipe\tx", '\t'), [["5\" pipe", "x"]]);
}

#[test]
fn column_names_round_trip() {
    for (i, name) in [
        (0, "A"),
        (25, "Z"),
        (26, "AA"),
        (51, "AZ"),
        (52, "BA"),
        (701, "ZZ"),
    ] {
        assert_eq!(col_name(i), name);
        assert_eq!(refs::col_index(name), Some(i));
    }
}
