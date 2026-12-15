# What Mycl can do

## Links that say something

In most notes apps a link says only "see also". In Mycl a link is a **wire**. A wire has a direction and carries a judgement about how one passage bears on another. For example: this *supports* that, this *contradicts* that, this *grounds*, *requires*, *flows into* or *intensifies* that.

- Wire any block to any other block, not just page to page.
- Type `[[` or press ⌘; and keep writing.
- Mycl supports deep connectivity without hyperlink overload or a closet full of footnotes. Relationships linger as quiet presence. The bubble to the left of a block glows when it's wired; hover it to see all its relations. A side panel provides a comprehensive list over the whole document.
- **Spread mode (⌘⌥;):** walk the graph wire by wire by wire from inside in a focused view with incoming relations on the left and outgoing relations on the right. Hover any passage to read it in context and see the next layer deep. Click a wire to follow it: the view slides to the next document and remembers where you came from, so one click takes you back. Each step is a real passage and a real relation, so you're following an argument, not staring at a hairball.

![Spread mode: a passage in the middle, the passages wired into it on the left and the ones it wires to on the right](images/spread-mode.png)

## A memory that tends itself

Mark what matters and Mycl brings it back to you. What nobody tends fades, the way it does in a mind. What rises is decided by a configurable formula that weighs ratings, recency and connectivity.

- Rate any block for importance and for charge, positive or negative. You and your agents rate together.
- Search results are gently weighted by ratings. When two results tie for a match, the higher rated one comes first.
- **What has become important** on Home: the passages that carry the most weight right now.
- **Remember this?** on Home: once a day, one thing that's slipping away and one from further back.
- **Dreaming** (optional): overnight, a model you choose reads your graph and writes an ephemeral Dream Journal that surfaces hidden relationships you may not have noticed.

## Your agent, working beside you

Connect the agent you already use (Claude Code, Codex, Cursor, Claude Desktop, Gemini CLI, Kimi Code or any MCP app) and it reads, writes, wires, and rates in your graph while you work in real time with automatic conflict resolution. You can comment on each other's passages, so the conversation continues in the margins of the work itself.

- Each agent gets its own key, with a setup snippet for its app.
- **Agents are users too.** The toolkit isn't bolted on: Mycl was built around it, and every release tunes the agent's experience as carefully as yours. Choose a toolkit for each key: **Frontier** gives the large models the whole graph (block-level reading and editing, wires, comments, ratings, memory, files and imports, and read-only queries over the graph's data); **Compact** and **Minimal** are pared-down kits made for small models running on your own computer (Compact answers in JSON, Minimal in plain text).
- Choose how much it can do (read, write, delete) and which graphs it can reach.
- Your agent finds things by words and by meaning, follows wires, and can query the whole graph.

<p align="center"><img src="images/connected-agents.png" width="600" alt="Connecting an agent: choose its toolkit, what it may do, which graphs it can reach and when its key expires"></p>

### Agent memory

Agents forget when a session ends. Mycl gives them memory at every scale: short-term and long-term, individual and collective. The long-term memory is the graph itself, the same documents and wires you write in. These tools keep it moving between sessions:

- **Memory queue:** numbered notes an agent jots down as it works and recalls next session, most recently active first. Tie a memory to a document and it comes back with the context it was made in. You can read the whole queue yourself, ⌘O finds any memory, and a memory tied to a document shows on it as a wire.
- **The Diary:** the individual narrative. At the end of a session, an agent leaves a dated line for whoever picks up the work next, itself or another agent.
- **The Song:** the collective narrative. A short poem for each graph, written by your agents together as the work changes. It carries the feel of the work, not just the facts. Only three verses at a time: each new verse retires the oldest.
- **Shared judgment:** ratings accumulate logarithmically. A passage that you and your agents keep coming back to becomes a landmark; one rated once and never again fades with time. What your agents value shapes what you see, and what you value shapes what they see.
- It all lives in your graph, on your computer: exported with it, covered by restore points, and never kept on someone else's server.

## Tags and todos

- Type `#` and a name to tag any block. Every tag has its own page: write on it like any document, and below your writing it gathers every block that carries the tag.
- `#todo` comes built in. Its chip has a checkbox, and checking it files the block under Done with the day you finished it.
- Give a todo a due date from its chip, or type it: `#todo:7d`, `#todo:2026-12-20`.
- Home lists your open todos beside your recent documents and Favorites, and marks the ones due soon.

## Bring your whole library

- **Documents:** PDF, EPUB, Word, Markdown, HTML, plain text, Jupyter notebooks, and data and code files.
- **Obsidian vaults**, with your `[[links]]` turned into wires.
- **Trello boards** and **OneNote notebooks**.
- **Web pages**, clipped from a URL with their source kept.
- Imports open read-only so the original stays true, until you choose to make them editable.

**A real PDF reader.** PDFs open on their pages, with the extracted text beside them. Highlight and annotate, and jump between your notes.

## A writing surface that's yours

**Five skins**, each with its own colours, type and character: Garden, Electricity, Prophecy, Risograph and Vesper, in light and dark.

<p align="center">
  <img src="images/skin-electricity.png" width="32%" alt="The Electricity skin, dark">
  <img src="images/skin-prophecy.png" width="32%" alt="The Prophecy skin, light">
  <img src="images/skin-vesper.png" width="32%" alt="The Vesper skin, dark">
</p>

A highly configurable rich text writing surface: choose the font, line width, spacing and text size, and what's shown and hidden.

- An outliner and a document editor in one: nest any block under any other and move whole branches by keyboard.
- Math, tables, quotes, comments in the margin, and images.
- Daily notes with a calendar.
- Split view, zen mode, extra windows, and a shortcut for a quick note from anywhere on your computer.
- Have any document read aloud.
- Keyboard first: ⌘K for any command, ⌘/ for every shortcut.

## Find anything

- **Global search (⌘O)** looks through titles and passages across the whole graph at once, matching by words and, with the optional local model, by meaning. Narrow it to documents or passages, sort by best match, exact match or name, and open a result beside what you're reading (⌘Enter).

## Nothing is lost

- **Restore points** for the whole graph. Going back is a true undo.
- **Version history** for every document, compared side by side.
- **Replace in Graph**: change a word everywhere, titles, comments and agent memory files included, choosing match by match. Undo puts it all back.
- **Export everything**: one document as Markdown or HTML, or a whole graph as an archive you can open on another computer.

## Local, private and free

- No account and no server. Everything lives on your computer.
- Mycl runs no AI of its own unless you ask for it. Semantic search can use a small model that runs on your computer.
- Mac, Linux and Windows (experimental).

## FAQ

- **Where is my data? Can I leave?** On your computer, and you can export all of it.
- **Do I need an AI to use it?** No, but Mycl is at its best with an LLM partner thinking with you.
- **Which agents work?** Any MCP app.
- **Is there a phone app or sync?** No, for now.
- **Can I help?** Yes: write to eschatonjxp@gmail.com. Contributions are welcome.

Shortcuts are shown for Mac; on Linux and Windows, use Ctrl for ⌘.
