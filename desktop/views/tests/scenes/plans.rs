//! The Plans screen where the plans have an order: the made-up plans of a shop. Their files are
//! in the fake core, so what a person changes there is read back by the same rules.

use desktop_model::plans::PlanAsk;
use testkit::core::OrderFailure;

use super::*;

/// One plan to a line: its id, its project, its path, its title, its steps (done, doing, to do,
/// and the one it is at), the tools that wrote it, the session on it, how many minutes ago it
/// changed, and its lines about order, with a stroke between them.
const TEAM: &str = "
checkout | shop | personal/plans/checkout.md | Checkout fails when the cart is empty | 3 1 2 Wire retry backoff into the webhook | claude-code | 1 | 4 |
helpers | shop | plans/price-helpers.md | Rename the price helpers | 4 0 1 Remove the old names | antigravity | 2 | 31 |
typeface | brand | personal/plans/typeface.md | Choose the typeface | | claude-code | | 118 | Waits for: the owner: write the chosen typeface into this plan
prices | shop | plans/price-table.md | Move the prices to one table | 4 1 2 Copy the old prices over | codex | 7 | 9 |
coupon | shop | plans/coupon.md | Add a coupon field to the cart | 2 1 3 Validate the code on the server | claude-code antigravity | 3 | 1 |
slips | brand | plans/slip-printer.md | Packing slips from the new printer | 1 1 2 Print two to a page | codex | 8 | 11 |
search | shop | personal/plans/search.md | Speed up the product search | 1 1 4 Add the trigram index | claude-code | 4 | 2 |
count | warehouse | plans/count.md | Count the stock with a phone | 3 1 4 Read a barcode in bad light | claude-code | 9 | 16 |
spring | shop | plans/spring/README.md | Spring launch | | claude-code | | 165 |
home | shop | plans/spring/home.md | Spring launch: the home page | 6 0 0 | claude-code | | 1018 | Part of: plans/spring/README.md
photos | shop | plans/spring/photos.md | Spring launch: photos of the products | 2 1 1 Cut out the backgrounds | codex | 6 | 20 | Part of: plans/spring/README.md
letter | shop | plans/spring/mails.md | Spring launch: the mail to customers | 0 0 5 Write the subject line | claude-code | | 164 | Part of: plans/spring/README.md / Waits for: plans/spring/home.md
codes | shop | plans/spring/codes.md | Spring launch: discount codes | 0 0 4 One code for each customer | claude-code | | 164 | Part of: plans/spring/README.md / Waits for: plans/coupon.md
labels | shop | plans/spring/labels.md | Spring launch: labels on the photos | 0 0 3 Place the label | claude-code | | 163 | Part of: plans/spring/README.md / Waits for: plans/spring/photos.md
icons | brand | personal/plans/icons.md | Icons as one set | 1 1 3 Draw the parcel | antigravity | 5 | 27 |
tokens | brand | plans/tokens.md | Move the colour tokens to v2 | 0 0 5 List the tokens in use | codex | | 190 |
q3 | shop | personal/plans/q3.md | Q3 rollout | 0 0 6 Agree on the date | | | 1500 |
logo | brand | plans/logo.md | New logo on every page | 0 0 3 Replace the file in the header | codex | | 188 | Waits for: plans/tokens.md
dark | brand | plans/dark.md | Dark colours | 0 0 7 Measure the contrast | | | 4430 | Waits for: plans/tokens.md
slip | brand | plans/slip.md | The packing slip in the new style | 0 0 3 Place the logo | | | 1415 | Waits for: plans/logo.md, plans/slip-printer.md
tax | shop | plans/price-tax.md | Show prices with tax | 0 0 5 One function for the tax | codex | | 1110 | Waits for: plans/price-table.md
currencies | shop | plans/price-currencies.md | Prices in other currencies | 0 0 8 Choose where the rates come from | codex | | 1109 | Waits for: plans/price-tax.md
portugal | shop | plans/portugal.md | Open the shop in Portugal | 0 0 6 Translate the checkout | | | 1100 | Waits for: plans/price-currencies.md
scanners | warehouse | plans/scanners.md | Move to the new scanners | | | | 4500 | Waits for: @Luis: order two scanners
words | brand | personal/plans/words.md | Words we use in the shop | | | | 5475 |
webhook | shop | plans/webhook.md | Stripe webhook retries | 5 0 0 | codex claude-code | | 2900 |
night | warehouse | plans/night-report.md | Stock report every night | 5 0 0 | codex | | 5388 |
";

const SMALL: &str = "
orders | cafe | personal/plans/order-online.md | Order online | 2 1 3 Keep the basket when the page closes | claude-code | 4 | 3 |
hours | cafe | personal/plans/opening-hours.md | Opening hours on holidays | 0 0 3 List the holidays of 2027 | codex | | 132 |
mail | cafe | personal/plans/mail-when-ready.md | Send a mail when the order is ready | 0 0 4 Choose who sends the mails | claude-code | | 100 | Waits for: personal/plans/order-online.md
page | cafe | personal/plans/menu.md | Move the menu out of the page | 5 0 0 | codex | | 2575 |
";

const FREE: &str = "
orders | cafe | personal/plans/order-online.md | Order online | 2 1 3 Keep the basket when the page closes | claude-code | 4 | 3 |
mail | cafe | personal/plans/mail-when-ready.md | Send a mail when the order is ready | 0 0 4 Choose who sends the mails | claude-code | | 100 |
hours | cafe | personal/plans/opening-hours.md | Opening hours on holidays | 0 0 3 List the holidays of 2027 | codex | | 132 |
taste | cafe | personal/plans/taste.md | Ask how it tasted | 0 0 3 Write the question | claude-code | | 90 | Waits for: personal/plans/mail-when-ready.md
";

const STATES: &str = "
checkout | shop | personal/plans/checkout.md | Checkout fails when the cart is empty | 3 1 2 Wire retry backoff into the webhook | claude-code | 1 | 4 |
reader | shop | personal/plans/reader.md | Pay with a card | | claude-code | | 118 | Waits for: the owner: buy the card reader
table | shop | plans/table.md | Pay at the table | 0 0 5 Draw the page | codex | | 139 | Waits for: @Ana: sign the contract with the bank / Waits for: plans/order-online.md
till | shop | plans/till.md | The till on the Mac | 3 1 5 Print without a dialog | claude-code | 3 | 150 | Waits for: @Ana: buy the test laptop
points | shop | plans/points.md | Points for each payment | 0 0 2 Choose the gifts | claude-code | | 1560 | Waits for: personal/plans/reader.md
orders | shop | plans/order-online.md | Order online | 2 1 3 Keep the basket when the page closes | claude-code | 4 | 3 |
prices | shop | plans/price-table.md | Move the prices to one table | 4 1 2 Copy the old prices over | codex | | 9 |
kitchen | shop | plans/kitchen.md | Print the kitchen ticket | 1 1 2 Choose the paper | codex | | 20 | Waits for: plans/order-online.md
spring | shop | plans/spring/README.md | Spring launch | | claude-code | | 60 |
home | shop | plans/spring/home.md | Spring launch: the home page | 6 0 0 | claude-code | | 1018 | Part of: plans/spring/README.md
photos | shop | plans/spring/photos.md | Spring launch: photos of the products | 2 1 1 Cut out the backgrounds | codex | 6 | 21 | Part of: plans/spring/README.md
labels | shop | plans/spring/labels.md | Spring launch: labels on the photos | 0 0 3 Place the label | claude-code | | 163 | Part of: plans/spring/README.md / Waits for: plans/spring/photos.md
summer | shop | plans/summer/README.md | Summer launch | | claude-code | | 48 | Waits for: @Luis: order the flags
ice | shop | plans/summer/ice.md | Summer launch: the ice cream page | 1 0 3 Draw the page | claude-code | | 48 | Part of: plans/summer/README.md
terrace | shop | plans/summer/terrace.md | Summer launch: the terrace | 2 0 0 | claude-code | | 61 | Part of: plans/summer/README.md
poster | shop | plans/summer/poster.md | Summer launch: the poster | 0 0 2 Draw it | claude-code | | 62 | Part of: plans/summer/README.md / Waits for: plans/summer/ice.md
neighbours | shop | plans/summer/letter.md | Summer launch: a letter to the neighbours | | | | 63 | Part of: plans/summer/README.md
hours | shop | personal/plans/opening-hours.md | Opening hours on holidays | 0 0 3 List the holidays of 2027 | codex | | 132 |
again | shop | plans/again.md | Order again with one press | 0 0 4 Find the last order | claude-code | | 100 | Waits for: plans/cards.md
bags | shop | plans/bags.md | Pack in paper | 0 0 2 Count a week | claude-code | | 130 | Waits for: nothing (done: order the paper bags)
cups | shop | plans/cups.md | Count the cups | 0 0 4 Make the list | codex | | 228 | Waits for: plans/stock.md
scan | shop | plans/scanners.md | Move to the new scanners | | | | 5940 | Waits for: @Luis: order two scanners
gift | shop | plans/gift.md | Gift cards | | | | 6000 | Waits for: personal/plans/somewhere.md
mail | shop | personal/plans/mail-when-ready.md | Send a mail when the order is ready | 0 0 4 Choose who sends the mails | claude-code | | 100 | Waits for: plans/order-online.md
taste | shop | personal/plans/taste.md | Ask how it tasted | 0 0 3 Write the question | claude-code | | 89 | Waits for: personal/plans/mail-when-ready.md
tax | shop | plans/price-tax.md | Show prices with tax | 0 0 5 One function for the tax | codex | | 1110 | Waits for: plans/price-table.md
wall | shop | plans/price-list.md | The price list for the wall | 0 0 3 Place the logo | | | 1415 | Waits for: plans/price-tax.md, plans/price-table.md
portugal | shop | personal/plans/portugal.md | Open the shop in Portugal | 0 0 6 Translate the checkout | | | 1420 | Waits for: plans/price-tax.md, plans/price-table.md, personal/plans/mail-when-ready.md
shelf | shop | plans/barcodes.md | A barcode on every shelf | 0 0 4 Number the shelves | claude-code | | 2699 | Waits for: plans/labels.md
print | shop | plans/labels.md | Print labels from the browser | 0 0 5 Choose the size | codex | | 2700 | Waits for: plans/barcodes.md
empty | shop | personal/plans/words.md | Words for the empty pages | | | | 2668 |
cards | shop | plans/cards.md | Take cards online | 4 0 0 | claude-code | | 101 |
type | shop | plans/typeface.md | Choose the typeface | | codex | | 4378 | Done: 2026-12-12
";

const CIRCLE: &str = "
shelf | warehouse | plans/barcodes.md | A barcode on every shelf | 0 0 4 Number the shelves | claude-code | | 1259 | Waits for: plans/labels.md
print | warehouse | plans/labels.md | Print labels from the browser | 0 0 5 Choose the size of the label | codex | | 1240 | Waits for: plans/barcodes.md
desk | warehouse | plans/returns/README.md | Returns desk | 0 0 2 Agree on the days | | | 2820 | Waits for: plans/refunds.md
refund | warehouse | plans/refunds.md | Refunds in one step | 0 0 4 Find the first payment | claude-code | | 2800 | Waits for: plans/returns/check.md
parcel | warehouse | plans/returns/check.md | Returns desk: who checks the parcel | 0 0 3 List what can be wrong | | | 2815 | Part of: plans/returns/README.md
stock | warehouse | plans/levels.md | Show the stock in the shop | 0 0 6 Ask for the number once a minute | | | 1520 |
";

/// Projects and sessions of the scenes here, by the words of the tables.
const PROJECTS: [&str; 4] = ["shop", "brand", "warehouse", "cafe"];

fn project_id(name: &str) -> String {
    let n = PROJECTS.iter().position(|p| *p == name).expect("a project") + 1;
    format!("9a0e0000-0000-4000-8000-00000000000{n}")
}

/// Puts the plans of a table into the fake core.
fn put(s: &mut Scene, table: &str) {
    for line in table.trim().lines() {
        let f: Vec<&str> = line.split('|').map(str::trim).collect();
        let [id, project, path, title, steps, tools, session, ago, order] = f[..] else {
            panic!("not a plan: {line}");
        };
        let mut text = format!("# {title}\n\n{}\n\n", order.replace(" / ", "\n"));
        let mut parts = steps.splitn(4, ' ');
        let mut n = || parts.next().map_or(0, |n| n.parse().unwrap_or(0));
        let (done, doing, left) = (n(), n(), n());
        let at = parts.next().unwrap_or("The last step");
        for i in 0..done {
            text.push_str(&format!("- [x] Step {i}\n"));
        }
        for i in 0..doing + left {
            let word = if i < doing { "(doing) " } else { "" };
            let step = if i == 0 { at } else { "Another step" };
            text.push_str(&format!("- [ ] {word}{step}\n"));
        }
        let changed = api::Time(api::examples::NOW.0 - ago.parse::<i64>().unwrap() * 60_000);
        let of = project_id(project);
        s.core.put_plan((&of, project), id, path, &text, changed);
        s.files.lock().unwrap().hands.push(Hands {
            plan: id.into(),
            tools: tools.split_whitespace().map(str::to_owned).collect(),
            session: (!session.is_empty()).then(|| id_of(SESSION, session)),
        });
    }
}

/// The Plans screen with these plans, in a window of this size.
fn with(table: &str, window: (f32, f32)) -> Scene {
    let used = PROJECTS.map(|p| table.contains(&format!("| {p} |")).then_some(p));
    let projects = used.into_iter().flatten().map(|name| {
        let mut p = match name {
            "cafe" => machine_project(),
            _ => project("ok"),
        };
        p["project"]["id"] = project_id(name).into();
        p["project"]["name"] = name.into();
        p
    });
    let mut s = files_with(projects.collect(), Vec::new(), false);
    put(&mut s, table);
    s.window = Some(window);
    show(&mut s);
    s
}

/// Reads the plans and shows their screen.
fn show(s: &mut Scene) {
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Plans,
        now,
    });
}

/// A team's plans in three projects, with four more sessions, two of them of other people.
pub fn plans_order() -> Scene {
    let mut s = with(TEAM, (1180., 900.));
    {
        let mut f = s.files.lock().unwrap();
        f.more_sessions = vec![
            ("7", "codex", "Move the prices to one table"),
            ("8", "codex", "Packing slips from the new printer"),
            ("9", "claude-code", "Count the stock with a phone"),
            ("6", "codex", "Spring launch: photos of the products"),
        ];
        f.people = vec![
            (id_of(SESSION, "9"), "Luis".into()),
            (id_of(SESSION, "6"), "Ben".into()),
        ];
    }
    s.account = ana_signed_in();
    s.read_account();
    show(&mut s);
    s.feed(api::feed::FeedKind::Session, &id_of(SESSION, "9"));
    s
}

/// The same in a narrow window.
pub fn plans_order_narrow() -> Scene {
    let mut s = plans_order();
    s.window = Some((620., 900.));
    s
}

/// The four plans of a café, on one computer.
pub fn plans_order_small() -> Scene {
    with(SMALL, (1000., 660.))
}

/// Four plans, and one of them can get a wait.
pub fn plans_order_free() -> Scene {
    with(FREE, (1000., 660.))
}

/// A row for every state a plan can be in.
pub fn plans_order_states() -> Scene {
    let mut s = with(STATES, (1000., 3000.));
    s.account = ana_signed_in();
    s.read_account();
    s
}

/// Plans that wait for each other.
pub fn plans_order_circle() -> Scene {
    with(CIRCLE, (1000., 660.))
}

/// Every plan is done.
pub fn plans_order_done() -> Scene {
    let done = "\
page | cafe | personal/plans/menu.md | Move the menu out of the page | 5 0 0 | codex | | 2575 | Waits for: personal/plans/order-online.md
orders | cafe | personal/plans/order-online.md | Order online | 6 0 0 | claude-code | | 2600 |";
    with(done, (1000., 660.))
}

/// Sixty plans, one of them with a title of ninety characters.
pub fn plans_order_long() -> Scene {
    let mut table = String::from(
        "long | shop | plans/long.md | Say on every page of the shop when an order can be collected, and what to do if it is late | 2 1 3 Say it on the page of the basket, and on that of the order | claude-code | 4 | 1 |\n",
    );
    for i in 1..60 {
        let wait = match i % 3 {
            0 => format!("Waits for: plans/shelf-{}.md", i - 1),
            _ => String::new(),
        };
        table.push_str(&format!(
            "shelf-{i} | shop | plans/shelf-{i}.md | Number shelf {i} | 0 0 4 Print the sign | codex | | {} | {wait}\n",
            i + 60
        ));
    }
    with(&table, (1000., 660.))
}

/// "…" pressed on a plan that waits.
pub fn plans_order_menu() -> Scene {
    let mut s = plans_order_small();
    open_menu(&mut s, "mail");
    s
}

pub fn open_menu(s: &mut Scene, file: &str) {
    let now = s.now;
    s.send(
        Action::OpenPlanMenu {
            project: project_id("cafe"),
            file: file.into(),
        }
        .msg(now, String::new)
        .expect("a message"),
    );
}

/// The mail now waits for the order: the line says so, with Undo.
pub fn plans_order_told() -> Scene {
    let mut s = plans_order_free();
    wait_for_orders(&mut s);
    s
}

/// The same, but the file could not be written.
pub fn plans_order_not_saved() -> Scene {
    let mut s = plans_order_free();
    s.core.fail_next_order(OrderFailure::NotWritten);
    wait_for_orders(&mut s);
    s
}

/// The same in a narrow window, where the line needs two.
pub fn plans_order_not_saved_narrow() -> Scene {
    let mut s = plans_order_not_saved();
    s.window = Some((620., 900.));
    s
}

fn wait_for_orders(s: &mut Scene) {
    let now = s.now;
    let change = Action::ChangePlan {
        project: project_id("cafe"),
        file: "mail".into(),
        ask: PlanAsk::WaitForPlan("orders".into()),
    };
    s.send(change.msg(now, String::new).expect("a message"));
}
