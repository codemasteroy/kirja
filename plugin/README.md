# kirja plugin for Claude: Finnish bookkeeping with AI drafts

Lets Claude work with a local `.kirja` ledger from [kirja](../README.md), the free, open-source Finnish bookkeeping program (*kirjanpito-ohjelma*). Claude can book receipts (*kuitit*) and purchase invoices as drafts and check a VAT period (*ALV-kausi*) before you file it in OmaVero:

- **`book-receipts`**: turns receipts and purchase invoices into voucher drafts, or fills in drafts that came from the Kirja Kuitti phone app, with a duplicate check and a rationale.
- **`vat-review`**: checks a VAT period for errors before you file or lock it.
- **kirja MCP server**: runs your installed `kirja` program. The program is not bundled.

Claude only creates **drafts**. You approve them in the desktop app (**F8**) or with `kirja draft commit`. The plugin never enables `--allow-direct-commit`.

## Where it works

| Where | Skills | Ledger connection |
|---|---|---|
| Claude Code (terminal, and the Code tab in Claude Desktop) | Yes | Included |
| Claude Desktop: Chat | Yes | [Add it separately](#claude-desktop-chat) |
| Claude Desktop: Cowork | Yes | Not from this plugin, because Cowork does not ask for the settings it needs. Untested with a separately added server |

## Claude Code

Requires kirja 0.4.5 or later.

```bash
claude plugin marketplace add codemasteroy/kirja
claude plugin install kirja@kirja \
  --config kirja_binary=/Applications/kirja.app/Contents/MacOS/kirja-desktop \
  --config ledger_file="$HOME/Documents/yritys.kirja" \
  --config documents_dir="$HOME/Documents/Kuitit"
```

Use full paths. To change them later, run `/plugin` and configure kirja. Check the connection with `/mcp`.

If you already added a `kirja` MCP server by hand, remove it so that Claude does not see two copies.

The plugin connects to one ledger. Before booking, Claude states which organization it is connected to.

## Claude Desktop chat

Chat loads a plugin's skills but not its local MCP server, so set up the two parts separately.

1. **Ledger connection:** in kirja, open **F10 Asetukset** (**F8 Luonnokset & MCP** in kirja 0.28 and older) and copy the generated configuration, or run `kirja mcp yritys.kirja --allow-dir ~/Documents/Kuitit --print-config`. In Claude Desktop, open **Settings > Developer > Edit Config**, merge the `kirja` entry into `mcpServers`, and restart the app.
2. **Skills:** zip the `plugin` folder's contents and upload the file at [claude.ai/customize/plugins](https://claude.ai/customize/plugins) with **Add > Upload plugin**.

A receipt pasted into the chat can be read but not attached to the draft. Put the file in your receipts folder and give Claude its path, or attach it yourself in F8.

## Privacy

The kirja server runs on your computer and makes no network connections. But what Claude reads through it, such as vouchers, reports and receipts, is sent to Anthropic as part of the conversation. Make sure that suits your organization before connecting a real ledger.

The server can read and create files only in the receipts folder you choose. Use a dedicated folder.

## Using kirja 0.4.5

This version has no VAT code for the 13.5% reduced rate in force since 1 January 2026, and its VAT report can add the VAT on credit notes instead of subtracting it. The skills flag both, but updating kirja is the real fix.
