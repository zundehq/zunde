//! The numbers as one page of HTML.
//!
//! The page is text and a few drawn bars. It holds no script, loads
//! nothing but its one stylesheet, and has no link that leads anywhere.
//! Every piece of text that is written into it, from a file or from this
//! program, goes through [`escaped`] first, so nothing in a file can
//! become a part of the page's own markup.
//!
//! **A bound is rounded outwards here as well.** A lower end is rounded
//! down to the tenth of a per cent that is shown and an upper end up, so
//! the interval on the page is never narrower than the one counted.

use platform_stats::number::{Difference, Family, Figure, Number, Percentile, Share};

/// The page's stylesheet.
pub const STYLE: &str = include_str!("style.css");

/// Where the page finds its stylesheet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Beside it, under the name `style.css`: the page as it is served.
    Beside,
    /// Within it: the page as it is written to a file.
    Within,
}

/// The same text, with the five characters that mean something to HTML
/// written as their names.
pub fn escaped(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => safe.push_str("&amp;"),
            '<' => safe.push_str("&lt;"),
            '>' => safe.push_str("&gt;"),
            '"' => safe.push_str("&quot;"),
            '\'' => safe.push_str("&#39;"),
            other => safe.push(other),
        }
    }
    safe
}

/// The whole page.
pub fn page(families: &[Family], style: Style) -> String {
    let mut page = String::new();
    page.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    page.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    page.push_str("<meta name=\"referrer\" content=\"no-referrer\">\n<title>Numbers</title>\n");
    match style {
        Style::Beside => page.push_str("<link rel=\"stylesheet\" href=\"style.css\">\n"),
        Style::Within => page.push_str(&format!("<style>\n{STYLE}</style>\n")),
    }
    page.push_str("</head>\n<body>\n<main>\n<h1>Numbers</h1>\n");
    page.push_str(
        "<p class=\"lead\">What was counted from the files this page was made from, and nothing else. \
         A count is what the files hold. A share comes with an interval: were the same count made again \
         and again on new units of the same kind, sessions, tasks, operations or requests as the number \
         says, the interval would hold the true share at least 95 times in 100. It promises that only if \
         they are a fair sample and do not influence each other.</p>\n",
    );
    page.push_str(
        "<p class=\"lead\">What is not known is never counted as nought. It is told apart, and the \
         interval is the one that holds whatever it was. So a share's per cent is of the units whose \
         answer is known, and its interval, of all of them.</p>\n",
    );
    for family in families {
        section(&mut page, family);
    }
    page.push_str("</main>\n</body>\n</html>\n");
    page
}

/// A name of the formats as words: `cost_and_time` as `Cost and time`.
fn as_words(name: &str) -> String {
    let mut words = name.replace('_', " ");
    if let Some(first) = words.get(..1) {
        let capital = first.to_ascii_uppercase();
        words.replace_range(..1, &capital);
    }
    words
}

/// A whole number with its thousands set apart: `12,345`.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut grouped = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && digits.len().saturating_sub(place).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Which way a figure is rounded to the tenth that is shown.
#[derive(Clone, Copy)]
enum Towards {
    Down,
    Up,
}

/// Parts per million as a per cent with one decimal.
fn per_cent(per_million: u32, towards: Towards) -> String {
    let tenths = match towards {
        Towards::Down => per_million / 1_000,
        Towards::Up => per_million.div_ceil(1_000),
    };
    format!("{}.{}%", tenths / 10, tenths % 10)
}

/// Parts per million, from a million below nought to a million above, as
/// points of a per cent with one decimal and a sign.
fn points(per_million: i64, towards: Towards) -> String {
    let tenths = match towards {
        Towards::Down => per_million.div_euclid(1_000),
        Towards::Up => per_million
            .saturating_neg()
            .div_euclid(1_000)
            .saturating_neg(),
    };
    let sign = match tenths {
        ..0 => "-",
        0 => "",
        1.. => "+",
    };
    let size = tenths.unsigned_abs();
    format!("{sign}{}.{}", size / 10, size % 10)
}

/// How wide a bar is drawn, in the units of its own drawing.
const BAR: u64 = 240;

/// A place on a bar that runs from nought to a million.
fn along(per_million: u64) -> u64 {
    per_million.min(1_000_000).saturating_mul(BAR) / 1_000_000
}

/// A drawn bar: a track, the interval as a band on it, and the share
/// counted as a mark, if there is one. `zero` draws a line where a
/// difference is nought.
fn bar(page: &mut String, from: u64, to: u64, mark: Option<u64>, zero: bool, says: &str) {
    let (from, to) = (along(from), along(to));
    let width = to.saturating_sub(from).max(2);
    page.push_str(&format!("<svg class=\"bar\" width=\"{BAR}\" height=\"16\" viewBox=\"0 0 {BAR} 16\" role=\"img\" aria-label=\"{}\">",
        escaped(says)));
    page.push_str(&format!(
        "<rect class=\"track\" x=\"0\" y=\"6\" width=\"{BAR}\" height=\"4\" rx=\"2\"/>"
    ));
    if zero {
        page.push_str(&format!(
            "<rect class=\"zero\" x=\"{}\" y=\"0\" width=\"1\" height=\"16\"/>",
            BAR / 2
        ));
    }
    page.push_str(&format!(
        "<rect class=\"band\" x=\"{}\" y=\"3\" width=\"{width}\" height=\"10\" rx=\"2\"/>",
        from.min(BAR.saturating_sub(width))
    ));
    if let Some(mark) = mark {
        page.push_str(&format!(
            "<rect class=\"point\" x=\"{}\" y=\"0\" width=\"2\" height=\"16\"/>",
            along(mark).min(BAR.saturating_sub(2))
        ));
    }
    page.push_str("</svg>");
}

fn section(page: &mut String, family: &Family) {
    page.push_str(&format!(
        "<section>\n<h2>{}</h2>\n",
        escaped(&as_words(family.name))
    ));
    if !family.lacks.is_empty() {
        page.push_str("<ul class=\"missing\">\n");
        for lack in &family.lacks {
            page.push_str(&format!(
                "<li><span class=\"label\">Missing.</span> {}</li>\n",
                escaped(lack)
            ));
        }
        page.push_str("</ul>\n");
    }

    let of_kind = |wanted: fn(&Figure) -> bool| -> Vec<&Number> {
        family
            .numbers
            .iter()
            .filter(|number| wanted(&number.figure))
            .collect()
    };
    let tiles = of_kind(|figure| matches!(figure, Figure::Count(_) | Figure::Word(_)));
    let bars = of_kind(|figure| matches!(figure, Figure::Share(_) | Figure::Difference(_)));
    let percentiles = of_kind(|figure| matches!(figure, Figure::Percentile(_)));
    let lists = of_kind(|figure| matches!(figure, Figure::Counts(_)));

    if !tiles.is_empty() {
        page.push_str("<div class=\"tiles\">\n");
        for number in tiles {
            let value = match &number.figure {
                Figure::Count(count) => grouped(*count),
                Figure::Word(word) => as_words(word),
                Figure::Counts(_)
                | Figure::Share(_)
                | Figure::Percentile(_)
                | Figure::Difference(_) => continue,
            };
            page.push_str("<div class=\"tile\">");
            heading(page, number);
            page.push_str(&format!("<p class=\"value\">{}</p>", escaped(&value)));
            page.push_str(&format!(
                "<p class=\"what\">{}</p></div>\n",
                escaped(number.what)
            ));
        }
        page.push_str("</div>\n");
    }

    if !bars.is_empty() {
        page.push_str("<table>\n");
        for number in bars {
            page.push_str("<tr><th scope=\"row\">");
            heading(page, number);
            page.push_str(&format!(
                "<p class=\"what\">{}</p></th>",
                escaped(number.what)
            ));
            match &number.figure {
                Figure::Share(share) => share_cells(page, share),
                Figure::Difference(difference) => difference_cells(page, difference),
                Figure::Count(_) | Figure::Counts(_) | Figure::Percentile(_) | Figure::Word(_) => {}
            }
            page.push_str("</tr>\n");
        }
        page.push_str("</table>\n");
    }

    if !percentiles.is_empty() {
        page.push_str("<table>\n");
        for number in percentiles {
            if let Figure::Percentile(percentile) = &number.figure {
                page.push_str("<tr><th scope=\"row\">");
                heading(page, number);
                page.push_str(&format!(
                    "<p class=\"what\">{}</p></th>",
                    escaped(number.what)
                ));
                percentile_cells(page, percentile);
                page.push_str("</tr>\n");
            }
        }
        page.push_str("</table>\n");
    }

    if !lists.is_empty() {
        page.push_str("<div class=\"counts\">\n");
        for number in lists {
            if let Figure::Counts(counts) = &number.figure {
                page.push_str("<div>");
                heading(page, number);
                page.push_str(&format!(
                    "<p class=\"what\">{}</p>\n<table>\n",
                    escaped(number.what)
                ));
                if counts.is_empty() {
                    page.push_str("<tr><td>None.</td></tr>\n");
                }
                for (of, count) in counts {
                    page.push_str(&format!(
                        "<tr><th scope=\"row\">{}</th><td class=\"count\">{}</td></tr>\n",
                        escaped(&as_words(of)),
                        grouped(*count)
                    ));
                }
                page.push_str("</table></div>\n");
            }
        }
        page.push_str("</div>\n");
    }

    if !family.not_shown.is_empty() {
        page.push_str("<ul class=\"not-shown\">\n");
        for one in &family.not_shown {
            page.push_str(&format!(
                "<li>Not shown: {} {}</li>\n",
                escaped(one.what),
                escaped(&one.why)
            ));
        }
        page.push_str("</ul>\n");
    }
    page.push_str("</section>\n");
}

/// A number's name as a heading, with what it is about.
fn heading(page: &mut String, number: &Number) {
    page.push_str(&format!("<h3>{}", escaped(&as_words(number.name))));
    if !number.about.is_empty() {
        page.push_str(&format!(
            " <span class=\"about\">{}</span>",
            escaped(&number.about)
        ));
    }
    page.push_str("</h3>");
}

fn share_cells(page: &mut String, share: &Share) {
    let low = per_cent(share.at_least_per_million, Towards::Down);
    let high = per_cent(share.at_most_per_million, Towards::Up);
    // The share of the units whose answer is known, to the nearest tenth.
    let counted = (share.counted > 0).then(|| {
        let tenths = u64::from(share.hits)
            .saturating_mul(1_000)
            .saturating_add(u64::from(share.counted / 2))
            .checked_div(u64::from(share.counted))
            .unwrap_or(0);
        (tenths, format!("{}.{}%", tenths / 10, tenths % 10))
    });
    page.push_str("<td class=\"bar\">");
    bar(
        page,
        u64::from(share.at_least_per_million),
        u64::from(share.at_most_per_million),
        counted
            .as_ref()
            .map(|(tenths, _)| tenths.saturating_mul(1_000)),
        false,
        &format!("interval from {low} to {high}"),
    );
    page.push_str("<div class=\"scale\"><span>0%</span><span>100%</span></div></td>");
    page.push_str("<td class=\"figure\">");
    match &counted {
        Some((_, shown)) => page.push_str(&format!(
            "<span class=\"of\">{} of {}</span> &middot; {shown}",
            grouped(u64::from(share.hits)),
            grouped(u64::from(share.counted))
        )),
        None => page.push_str("<span class=\"of\">Nothing counted</span>"),
    }
    if share.not_known > 0 {
        page.push_str(&format!(
            "<br><span class=\"not-known\">{} not known</span>",
            grouped(u64::from(share.not_known))
        ));
    }
    page.push_str(&format!(
        "<br><span class=\"interval\">interval {low} to {high}</span></td>"
    ));
}

fn difference_cells(page: &mut String, difference: &Difference) {
    let low = points(difference.at_least_per_million, Towards::Down);
    let high = points(difference.at_most_per_million, Towards::Up);
    let known = u64::from(difference.ahead)
        .saturating_add(u64::from(difference.behind))
        .saturating_add(u64::from(difference.even));
    // Ahead less behind among the tasks that are known, in parts per
    // million of them.
    let counted = (known > 0).then(|| {
        let lead = i64::from(difference.ahead).saturating_sub(i64::from(difference.behind));
        lead.saturating_mul(1_000_000)
            .checked_div(i64::try_from(known).unwrap_or(i64::MAX))
            .unwrap_or(0)
    });
    // The bar runs from all behind, at its left end, to all ahead.
    let on_the_bar =
        |per_million: i64| u64::try_from(per_million.saturating_add(1_000_000)).unwrap_or(0) / 2;
    page.push_str("<td class=\"bar\">");
    bar(
        page,
        on_the_bar(difference.at_least_per_million),
        on_the_bar(difference.at_most_per_million),
        counted.map(on_the_bar),
        true,
        &format!("interval from {low} to {high} points"),
    );
    page.push_str(
        "<div class=\"scale\"><span>-100</span><span>0</span><span>+100</span></div></td>",
    );
    page.push_str("<td class=\"figure\">");
    page.push_str(&format!(
        "<span class=\"of\">ahead on {}, behind on {}, even on {}</span>",
        grouped(u64::from(difference.ahead)),
        grouped(u64::from(difference.behind)),
        grouped(u64::from(difference.even))
    ));
    if let Some(counted) = counted {
        // To the nearest tenth of a point: half a tenth is added, away from nought.
        let nearest = counted.saturating_add(if counted < 0 { -500 } else { 500 });
        let towards = if counted < 0 {
            Towards::Up
        } else {
            Towards::Down
        };
        page.push_str(&format!(" &middot; {} points", points(nearest, towards)));
    }
    if difference.not_known > 0 {
        page.push_str(&format!(
            "<br><span class=\"not-known\">{} not known</span>",
            grouped(u64::from(difference.not_known))
        ));
    }
    page.push_str(&format!(
        "<br><span class=\"interval\">interval {low} to {high} points</span></td>"
    ));
}

fn percentile_cells(page: &mut String, percentile: &Percentile) {
    let or_not_known = |end: Option<u64>| end.map_or_else(|| "not known".to_owned(), grouped);
    page.push_str("<td class=\"figure\">");
    match percentile.among_the_known {
        Some(value) => page.push_str(&format!(
            "<span class=\"of\">{}</span> among the {} known",
            grouped(value),
            grouped(u64::from(percentile.values))
        )),
        None => page.push_str("<span class=\"of\">No value known</span>"),
    }
    if percentile.not_known > 0 {
        page.push_str(&format!(
            "<br><span class=\"not-known\">{} not known</span>",
            grouped(u64::from(percentile.not_known))
        ));
    }
    if percentile.may_be_more > 0 {
        page.push_str(&format!(
            "<br><span class=\"not-known\">{} may be more than they look</span>",
            grouped(u64::from(percentile.may_be_more))
        ));
    }
    page.push_str(&format!(
        "<br><span class=\"interval\">interval: at least {}, at most {}</span></td>",
        or_not_known(percentile.at_least),
        or_not_known(percentile.at_most)
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_stats::number::NotShown;

    #[test]
    fn the_five_characters_are_written_as_their_names() {
        assert_eq!(
            escaped(r#"<script>alert("a" & 'b')</script>"#),
            "&lt;script&gt;alert(&quot;a&quot; &amp; &#39;b&#39;)&lt;/script&gt;"
        );
        assert_eq!(escaped("plain words, 3 of 10"), "plain words, 3 of 10");
    }

    #[test]
    fn a_bound_is_rounded_outwards_to_the_tenth_that_is_shown() {
        assert_eq!(per_cent(66_739, Towards::Down), "6.6%");
        assert_eq!(per_cent(652_453, Towards::Up), "65.3%");
        assert_eq!(per_cent(0, Towards::Down), "0.0%");
        assert_eq!(per_cent(1, Towards::Up), "0.1%");
        assert_eq!(per_cent(1_000_000, Towards::Up), "100.0%");
        assert_eq!(per_cent(999_999, Towards::Down), "99.9%");
        assert_eq!(per_cent(999_001, Towards::Up), "100.0%");
    }

    #[test]
    fn points_keep_their_sign_and_round_outwards() {
        assert_eq!(points(-12_345, Towards::Down), "-1.3");
        assert_eq!(points(-12_345, Towards::Up), "-1.2");
        assert_eq!(points(203_001, Towards::Up), "+20.4");
        assert_eq!(points(203_999, Towards::Down), "+20.3");
        assert_eq!(points(0, Towards::Down), "0.0");
        assert_eq!(points(-1, Towards::Down), "-0.1");
        assert_eq!(points(-1, Towards::Up), "0.0");
        assert_eq!(points(-1_000_000, Towards::Down), "-100.0");
        assert_eq!(points(1_000_000, Towards::Up), "+100.0");
    }

    #[test]
    fn numbers_and_names_are_set_out_for_reading() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(12_345_678), "12,345,678");
        assert_eq!(as_words("cost_and_time"), "Cost and time");
        assert_eq!(as_words(""), "");
    }

    fn family(numbers: Vec<Number>) -> Family {
        Family {
            name: "security",
            numbers,
            lacks: vec!["The export leaves out 2 places <of> the record.".to_owned()],
            not_shown: vec![NotShown {
                what: "Something & other.",
                why: "It is \"not\" there.".to_owned(),
            }],
        }
    }

    /// Text from a file cannot become markup: the only names of agent
    /// versions and faults a file can give are plain, and even so
    /// everything is escaped where it is written.
    #[test]
    fn nothing_handed_in_reaches_the_page_as_markup() {
        let hostile = "<img src=x onerror=alert(1)>";
        let numbers = vec![
            Number::new("denied", "What <b>it</b> counts.", Figure::Count(3)).about(hostile),
            Number::new("word", "A word.", Figure::Word(hostile.to_owned())),
            Number::new(
                "by_reason",
                "By reason.",
                Figure::Counts(vec![(hostile.to_owned(), 1)]),
            ),
        ];
        for style in [Style::Beside, Style::Within] {
            let page = page(&[family(numbers.clone())], style);
            assert!(!page.contains("<img"), "{page}");
            assert!(!page.contains("<b>"), "{page}");
            assert!(page.contains("&lt;img src=x onerror=alert(1)&gt;"));
            assert!(page.contains("2 places &lt;of&gt; the record"));
            assert!(page.contains("Something &amp; other. It is &quot;not&quot; there."));
            assert!(!page.contains("<script"));
        }
    }

    #[test]
    fn the_page_holds_no_script_and_loads_only_its_stylesheet() {
        let served = page(&[family(Vec::new())], Style::Beside);
        assert!(served.contains("<link rel=\"stylesheet\" href=\"style.css\">"));
        assert_eq!(served.matches("href=").count(), 1);
        assert_eq!(served.matches("src=").count(), 0);
        assert_eq!(served.matches("<style").count(), 0);
        assert_eq!(served.matches(" style=").count(), 0);
        let written = page(&[family(Vec::new())], Style::Within);
        assert_eq!(written.matches("href=").count(), 0);
        assert_eq!(written.matches("<style>").count(), 1);
        for page in [served, written] {
            assert!(!page.contains("<script"));
            assert!(!page.contains("javascript:"));
            assert!(!page.contains("http://") && !page.contains("https://"));
        }
    }

    #[test]
    fn a_share_is_shown_with_what_it_was_counted_from_and_what_is_not_known() {
        let share = Share::of(3, 9, 1).map(Figure::Share);
        let numbers: Vec<Number> = share
            .into_iter()
            .map(|figure| Number::new("sessions_flagged", "The share of sessions.", figure))
            .collect();
        let page = page(&[family(numbers)], Style::Beside);
        assert!(
            page.contains("<span class=\"of\">3 of 9</span> &middot; 33.3%"),
            "{page}"
        );
        assert!(page.contains("<span class=\"not-known\">1 not known</span>"));
        // The interval of 3 to 4 in 10, rounded outwards.
        assert!(page.contains("interval 6.6% to 73.8%"), "{page}");
    }

    #[test]
    fn a_share_of_nothing_is_not_shown_as_nought_per_cent() {
        let numbers: Vec<Number> = Share::of(0, 0, 4)
            .into_iter()
            .map(|share| {
                Number::new(
                    "sessions_flagged",
                    "The share of sessions.",
                    Figure::Share(share),
                )
            })
            .collect();
        let page = page(&[family(numbers)], Style::Beside);
        assert!(page.contains("Nothing counted"));
        assert!(page.contains("4 not known"));
        assert!(page.contains("interval 0.0% to 100.0%"));
        assert!(!page.contains("class=\"point\""));
        assert!(!page.contains("0 of 0"));
    }

    #[test]
    fn an_end_that_is_not_known_is_written_so() {
        let numbers: Vec<Number> = Percentile::of(90, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 2, 1)
            .into_iter()
            .map(|percentile| {
                Number::new("wait", "A wait.", Figure::Percentile(percentile)).about("90 in 100")
            })
            .collect();
        let page = page(&[family(numbers)], Style::Beside);
        assert!(
            page.contains("<span class=\"of\">9</span> among the 10 known"),
            "{page}"
        );
        assert!(page.contains("2 not known"));
        assert!(page.contains("1 may be more than they look"));
        assert!(page.contains("at most not known"), "{page}");
    }

    #[test]
    fn a_difference_is_shown_in_points_with_its_sign() {
        let numbers: Vec<Number> = Difference::of(30, 10, 60, 0)
            .into_iter()
            .map(|difference| Number::new("lead", "A lead.", Figure::Difference(difference)))
            .collect();
        let page = page(&[family(numbers)], Style::Beside);
        assert!(
            page.contains("ahead on 30, behind on 10, even on 60</span> &middot; +20.0 points"),
            "{page}"
        );
        assert!(page.contains("class=\"zero\""));
        assert!(page.contains("interval +"), "{page}");
    }
}
