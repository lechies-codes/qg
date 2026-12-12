use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Duration;

use caseless::default_case_fold_str;
use clap::{Parser, Subcommand};
use rand::seq::IndexedRandom;
use reqwest::blocking::Client;
use scraper::{Element, ElementRef, Html, Selector};
use serde::Deserialize;
use serde_json::Value;
use tempfile::NamedTempFile;

const USED_FILE: &str = "QGUsed.md";
const ZEN_API: &str = "https://zenquotes.io/api/quotes";
const ZEN_CREDIT: &str = "Inspirational quotes provided by [ZenQuotes API](https://zenquotes.io/).";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Parser)]
#[command(version, about = "Collect and use attributed quotes")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Collect quotes from a web page.
    Grab {
        #[arg(value_parser = collection_name)]
        name: String,
        link: String,
    },
    /// Move an unused quote to QGUsed.md and print it.
    Use {
        #[arg(value_parser = collection_name)]
        name: String,
        #[arg(
            short,
            long,
            required_unless_present = "author",
            conflicts_with = "author"
        )]
        random: bool,
        /// Pick a random quote by this author (also -ar <AUTHOR>).
        #[arg(long, value_name = "AUTHOR", value_parser = author_argument)]
        author: Option<String>,
    },
    /// Count the quotes attributed to each author in a collection.
    ListAuthors {
        #[arg(value_parser = collection_name)]
        name: String,
    },
    /// Collect quotes from the ZenQuotes API.
    Zenquote {
        #[arg(value_parser = collection_name)]
        name: String,
    },
}

fn collection_name(name: &str) -> std::result::Result<String, String> {
    if name.trim().is_empty() || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Err(
            "use a nonempty collection name without path separators or control characters".into(),
        );
    }
    Ok(name.to_owned())
}

fn author_argument(author: &str) -> std::result::Result<String, String> {
    let author = normalize(author);
    if author.is_empty() {
        return Err("provide a nonempty author name".into());
    }
    Ok(author)
}

fn cli_arguments() -> Vec<OsString> {
    let mut arguments: Vec<_> = std::env::args_os().collect();
    // Clap's short flags are single characters. Keep -ar as a spelling of --author.
    if arguments.get(1).is_some_and(|command| command == "use") {
        for argument in arguments.iter_mut().skip(2).take_while(|arg| *arg != "--") {
            if argument == "-ar" {
                *argument = "--author".into();
            }
        }
    }
    arguments
}

#[derive(Debug)]
struct Quote {
    text: String,
    author: String,
}

impl Quote {
    fn new(text: &str, author: &str) -> Option<Self> {
        let text = normalize(text);
        let author = normalize(author);
        if text.is_empty() || author.is_empty() {
            return None;
        }
        Some(Self { text, author })
    }

    fn key(&self) -> (String, String) {
        (self.text.clone(), default_case_fold_str(&self.author))
    }
}

fn normalize(text: &str) -> String {
    text.split(|character: char| character.is_whitespace() || character.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn fetch(url: &str) -> Result<String> {
    let response = Client::builder()
        .user_agent(concat!("qg/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .build()?
        .get(url)
        .send()?
        .error_for_status()?;
    Ok(response.text()?)
}

fn selector(css: &str) -> Selector {
    Selector::parse(css).expect("built-in CSS selector")
}

fn element_text(element: ElementRef<'_>, omit: &Selector) -> String {
    let mut text = String::new();
    for child in element.children() {
        if let Some(value) = child.value().as_text() {
            text.push_str(value);
        } else if let Some(child) = ElementRef::wrap(child) {
            if omit.matches(&child) {
                continue;
            }
            let block = matches!(
                child.value().name(),
                "br" | "div" | "p" | "li" | "blockquote"
            );
            if block {
                text.push(' ');
            }
            text.push_str(&element_text(child, omit));
            if block {
                text.push(' ');
            }
        }
    }
    text
}

fn scraped_quote(text: &str, author: &str) -> Option<Quote> {
    let text = text.trim();
    let quoted = text.trim_end_matches(['—', '–', '―', '-']).trim_end();
    let text = [('“', '”'), ('"', '"'), ('«', '»'), ('‘', '’')]
        .iter()
        .find_map(|(open, close)| quoted.strip_prefix(*open)?.strip_suffix(*close))
        .unwrap_or(text);
    let author = author
        .trim()
        .trim_start_matches(['—', '–', '―', '-'])
        .trim();
    Quote::new(text, author)
}

fn scrape_html(html: &str) -> Vec<Quote> {
    let document = Html::parse_document(html);
    let containers = selector(
        "blockquote, q, figure:has(blockquote), .quote, .quotation, .quote-card, .quote-item, \
         .quoteText, .quote-text, [itemtype$='/Quotation'], [itemtype$='/Quote'], [data-quote]",
    );
    let bodies = selector(
        "[itemprop~='text'], .quoteText, .quote-text, .quote-content, .quote-body, .text, blockquote, q",
    );
    let author_css = "[itemprop~='author'], .author, .quote-author, .quoteAuthor, .authorOrTitle, \
                      .attribution, .byline, footer, figcaption, cite";
    let authors = selector(author_css);
    let omit = selector(&format!("{author_css}, script, style"));
    let author_name = selector("[itemprop~='name']");
    let mut quotes = Vec::new();
    let mut extracted = HashSet::new();

    for container in document.select(&containers) {
        if extracted.contains(&container.id())
            || container
                .ancestors()
                .any(|parent| extracted.contains(&parent.id()))
        {
            continue;
        }

        let body = if bodies.matches(&container) {
            container
        } else {
            container.select(&bodies).next().unwrap_or(container)
        };
        let text = body
            .attr("content")
            .or_else(|| body.attr("data-quote"))
            .map(str::to_owned)
            .unwrap_or_else(|| element_text(body, &omit));
        let author = container
            .attr("data-author")
            .map(str::to_owned)
            .or_else(|| {
                let element = container.select(&authors).next().or_else(|| {
                    let sibling = container.next_sibling_element()?;
                    authors.matches(&sibling).then_some(sibling)
                })?;
                let element = element.select(&author_name).next().unwrap_or(element);
                Some(
                    element
                        .attr("content")
                        .map(str::to_owned)
                        .unwrap_or_else(|| element.text().collect()),
                )
            });

        let text = normalize(&text);
        let quote = author
            .as_deref()
            .and_then(|author| scraped_quote(&text, author))
            .or_else(|| {
                let (quote, author) = text
                    .rsplit_once(" — ")
                    .or_else(|| text.rsplit_once(" – "))
                    .or_else(|| text.rsplit_once(" ― "))?;
                scraped_quote(quote, author)
            });
        if let Some(quote) = quote {
            extracted.insert(body.id());
            quotes.push(quote);
        }
    }

    for script in document.select(&selector("script[type='application/ld+json']")) {
        if let Ok(value) = serde_json::from_str::<Value>(&script.text().collect::<String>()) {
            collect_linked_quotes(&value, &mut quotes);
        }
    }
    quotes
}

fn collect_linked_quotes(value: &Value, quotes: &mut Vec<Quote>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_linked_quotes(item, quotes);
            }
        }
        Value::Object(properties) => {
            let is_quote = |kind: &Value| matches!(kind.as_str(), Some("Quotation" | "Quote"));
            if properties.get("@type").is_some_and(|kind| {
                is_quote(kind)
                    || kind
                        .as_array()
                        .is_some_and(|kinds| kinds.iter().any(is_quote))
            }) && let Some(text) = value["text"].as_str()
                && let Some(author) = value["author"]
                    .as_str()
                    .or_else(|| value["author"]["name"].as_str())
                && let Some(quote) = scraped_quote(text, author)
            {
                quotes.push(quote);
            }
            for property in properties.values() {
                collect_linked_quotes(property, quotes);
            }
        }
        _ => {}
    }
}

fn needs_escape(character: char) -> bool {
    matches!(
        character,
        '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~'
    )
}

fn escape_markdown(text: &str) -> String {
    let mut escaped = String::new();
    for character in text.chars() {
        if needs_escape(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn unescape_markdown(text: &str) -> String {
    let mut unescaped = String::new();
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\\' && characters.peek().copied().is_some_and(needs_escape) {
            unescaped.push(characters.next().expect("peeked character"));
        } else {
            unescaped.push(character);
        }
    }
    unescaped
}

fn read_quotes(path: &str, allow_missing: bool) -> Result<Vec<Quote>> {
    let markdown = match fs::read_to_string(path) {
        Ok(markdown) => markdown,
        Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(format!("could not read {path}: {error}").into()),
    };

    let mut quotes = Vec::new();
    let mut lines = markdown.lines().enumerate().peekable();
    while let Some((index, line)) = lines.next() {
        if line.trim().is_empty() || line == ZEN_CREDIT {
            continue;
        }
        let malformed = || format!("invalid quote entry in {path} at line {}", index + 1);
        let text = line.strip_prefix("> ").ok_or_else(malformed)?;
        if lines.peek().is_some_and(|(_, line)| *line == ">") {
            lines.next();
        }
        let author = lines
            .next()
            .and_then(|(_, line)| line.strip_prefix("> — "))
            .ok_or_else(malformed)?;
        let quote = Quote::new(&unescape_markdown(text), &unescape_markdown(author))
            .ok_or_else(malformed)?;
        quotes.push(quote);
    }
    Ok(quotes)
}

fn stage_quotes(quotes: &[Quote], credit: Option<&str>) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(".")?;
    for quote in quotes {
        writeln!(
            file,
            "> {}\n>\n> — {}\n",
            escape_markdown(&quote.text),
            escape_markdown(&quote.author)
        )?;
    }
    if let Some(credit) = credit {
        writeln!(file, "{credit}")?;
    }
    file.as_file().sync_all()?;
    Ok(file)
}

fn save_quotes(file: NamedTempFile, path: &str) -> Result<()> {
    file.persist(path)
        .map_err(|error| format!("could not update {path}: {}", error.error))?;
    Ok(())
}

fn lock_collections() -> io::Result<File> {
    let lock = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(".qg.lock")?;
    lock.lock()?;
    Ok(lock)
}

fn add_quotes(path: &str, incoming: Vec<Quote>, credit: Option<&str>) -> Result<()> {
    let _lock = lock_collections()?;
    let mut quotes = read_quotes(path, true)?;
    let used = read_quotes(USED_FILE, true)?;
    let mut known: HashSet<_> = quotes.iter().chain(&used).map(Quote::key).collect();
    quotes.extend(
        incoming
            .into_iter()
            .filter(|quote| known.insert(quote.key())),
    );
    save_quotes(stage_quotes(&quotes, credit)?, path)
}

fn use_quote(path: &str, author: Option<&str>) -> Result<()> {
    let lock = lock_collections()?;
    let mut quotes = read_quotes(path, false)?;
    let mut used = read_quotes(USED_FILE, true)?;
    let known: HashSet<_> = used.iter().map(Quote::key).collect();
    let author_key = author.map(default_case_fold_str);
    let eligible: Vec<_> = quotes
        .iter()
        .enumerate()
        .filter_map(|(index, quote)| {
            let key = quote.key();
            (author_key.as_ref().is_none_or(|author| author == &key.1) && !known.contains(&key))
                .then_some(index)
        })
        .collect();
    let index = *eligible
        .choose(&mut rand::rng())
        .ok_or_else(|| match author {
            Some(author) => format!("no unused quotes by {author} in {path}"),
            None => format!("no unused quotes in {path}"),
        })?;
    used.push(quotes.remove(index));

    let collection_file = stage_quotes(&quotes, None)?;
    let used_file = stage_quotes(&used, None)?;
    // Record the quote in the used log first so an interrupted move cannot select it again.
    save_quotes(used_file, USED_FILE)?;
    save_quotes(collection_file, path)?;
    drop(lock);

    let quote = used.last().expect("selected quote");
    writeln!(io::stdout().lock(), "{} — {}", quote.text, quote.author)?;
    Ok(())
}

fn list_authors(path: &str) -> Result<()> {
    let mut authors = BTreeMap::new();
    for quote in read_quotes(path, false)? {
        let (_, count) = authors
            .entry(default_case_fold_str(&quote.author))
            .or_insert((quote.author, 0));
        *count += 1;
    }
    let mut output = io::stdout().lock();
    for (author, count) in authors.into_values() {
        writeln!(output, "{author}: {count}")?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct ZenQuote {
    #[serde(rename = "q")]
    text: String,
    #[serde(rename = "a")]
    author: String,
}

fn zen_quotes(json: &str) -> Result<Vec<Quote>> {
    let response: Vec<ZenQuote> = serde_json::from_str(json)
        .map_err(|error| format!("invalid ZenQuotes response: {error}"))?;
    let mut quotes = Vec::new();
    for item in response {
        if item.author.trim().eq_ignore_ascii_case("zenquotes.io") {
            return Err(format!("ZenQuotes: {}", item.text).into());
        }
        quotes.extend(Quote::new(&item.text, &item.author));
    }
    if quotes.is_empty() {
        return Err("ZenQuotes returned no quotes with authors".into());
    }
    Ok(quotes)
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::Grab { name, link } => {
            let quotes = scrape_html(&fetch(&link)?);
            if quotes.is_empty() {
                return Err(format!("no quotes with authors found at {link}").into());
            }
            add_quotes(&format!("QG-{name}.md"), quotes, None)
        }
        Command::Use { name, author, .. } => use_quote(&format!("QG-{name}.md"), author.as_deref()),
        Command::ListAuthors { name } => list_authors(&format!("QG-{name}.md")),
        Command::Zenquote { name } => add_quotes(
            &format!("zq-{name}.md"),
            zen_quotes(&fetch(ZEN_API)?)?,
            Some(ZEN_CREDIT),
        ),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse_from(cli_arguments());
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("qg: {error}");
            ExitCode::FAILURE
        }
    }
}
