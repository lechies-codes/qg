# Quote Grabber (QG)

`qg` collects quotes and their authors in Markdown files in the current directory.
Install the CLI with `cargo install --path .` using Rust 1.89 or later.

## Grabbing quotes

```text
qg grab <name> <link>
```

Collects attributed quotes from the page's HTML, including quote cards,
blockquotes with attribution, and JSON-LD quotations. Adds entries to
`QG-<name>.md` and skips pairs already in that collection or in `QGUsed.md`.
An entry matches when its quote text and case-insensitive author match after
whitespace normalization.

## Using a quote

```text
qg use <name> (-r|--random)
qg use <name> (-ar|--author) <AUTHOR>
```

Both modes randomly select a quote that does not appear in `QGUsed.md`. The
author mode limits the selection to a case-insensitive match for the full author
name. Wrap names containing spaces in quotes, as in
`qg use favorites -ar "Jane Austen"`.

The command moves the selected entry from `QG-<name>.md` to `QGUsed.md` and
prints the quote and its author to standard output.

## Listing authors

```text
qg list-authors <name>
```

Prints each author and their quote count in `QG-<name>.md`, grouping names that
differ only in case.

## Fetching ZenQuotes

```text
qg zenquote <name>
```

Fetches a batch from the [ZenQuotes API](https://docs.zenquotes.io/zenquotes-documentation/)
and saves it to `zq-<name>.md` with source attribution. The public endpoint
requires no API key or environment variables.

## Markdown format

Each entry uses a blockquote with a separate attribution line. Leave an empty
line between entries.

```markdown
> There is no charm equal to tenderness of heart.
>
> — Jane Austen
```
