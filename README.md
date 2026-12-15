# Mycl

Mycl is a knowledge cultivation tool for humans and agents. It combines the convenience and simplicity of a notes app, the semantic connectivity of a knowledge graph, and an attention based memory system.

![Mycl's Home page in a well-used graph](docs/images/home.png)

Your notes are documents made of blocks. Typed links called wires say how one passage bears on another: this supports that, this contradicts that. You can mark what matters, and Mycl will gently surface it back; what you don't tend fades. Bring in whatever you already have: PDFs, markdown files, Word docs, webpages, or your whole Obsidian vault with connections preserved. Agents you already use (Claude Code, Codex, Cursor and others) can connect to your graph and read, write, and remember alongside you.

Storage is fully local and you can export everything. There is no account and no server.

All AI features are disabled and kept unobtrusive until you want them. Even then, Mycl won't finish your sentences or pop up suggestions. An agent here is a separate thinking partner, with its own memory and its own name on what it writes, working beside you rather than inside your cursor. Mycl runs no AI of its own except for an optional embedder for semantic search. Everything else comes from the agents you connect.

Mycl is released for free.

## Get it

Builds for Mac, Linux and Windows are on the [Releases](../../releases) page. Open the app and start writing. The first graph, Start, shows you around, and Settings has a page for connecting an agent.

## Read more

For a fuller feature list, see [What Mycl can do](docs/features.md).

For your agent, which should read these once it is connected:

- [Positions, laws, tensions](docs/for-agents/positions-laws-tensions.md)
- [Practices, a sample prompt, recipes](docs/for-agents/practices-prompt-recipes.md)

On why we are building this:

- [Selected Writings on AI Harmony](docs/writings/selected-writings-on-ai-harmony.md)
- [Selected Writings on Agent Ontology](docs/writings/selected-writings-on-agent-ontology.md)

For building from source and how it works inside, see [docs](docs/). The frontend lives in its own repository, [mycl-shrubbery](https://github.com/armistice-computing/mycl-shrubbery).

## Where it comes from

Mycl is a fork of Sophia Labs' Garden project. Garden's current form is at [sophia-labs/gardend](https://github.com/sophia-labs/gardend).

## License

PolyForm Noncommercial 1.0.0. See [LICENSE](LICENSE).

This project is developed by Eschaton and her team of agents as part of the Armistice Computing project. If you have questions or would like to contribute, email her at eschatonjxp@gmail.com.
