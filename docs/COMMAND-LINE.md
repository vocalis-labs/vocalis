# Command line and MCP

Scripts and AI agents on your PC can ask Vocalis for one dictation, or for the
transcript of an audio or video file. This is off by default. Turn it on in
**Settings > Scripts and AI agents > Local access for scripts and AI agents**.
That section also shows the commands below with your own paths, ready to copy.

Vocalis must be running.

## Command line

Use `vocalis.cmd`, next to `vocalis.exe` in the install folder
(`%LOCALAPPDATA%\Vocalis` for the installer). It waits for the answer and
prints it. Called directly, `vocalis.exe` returns at once.

```powershell
& "$env:LOCALAPPDATA\Vocalis\vocalis.cmd" listen --until-silence
& "$env:LOCALAPPDATA\Vocalis\vocalis.cmd" listen --style brief --max-seconds 120 --json
& "$env:LOCALAPPDATA\Vocalis\vocalis.cmd" transcribe "C:\Recordings\meeting.mp3" --times --speakers
```

| Command | What it does |
|---|---|
| `listen` | Records once, with the pill showing, and prints the text instead of typing it. Stops on the stop shortcut, after `--max-seconds` (1 to 600, default 60), or with `--until-silence` when you stop talking. Esc cancels. |
| `listen --style S` | Writes it in one style: `auto`, `formal`, `casual`, `code`, `brief` (a clear prompt for an AI) or `verbatim`. Without it, your main style is used. |
| `transcribe FILE` | Prints a file's transcript. `--times` puts the time in front of each line, `--speakers` labels who speaks. |
| `--json` | Prints `{"ok": true, "text": "…"}` or `{"ok": false, "error": "…"}`. |
| `help` | Lists the commands. |

Exit codes: `0` done, `1` failed (the message says why), `2` wrong
arguments, `3` Vocalis is not running or local access is off.

Your dictionary, corrections and languages apply as in any dictation, and the
dictation goes to History as "Command line". Modes, typing while you talk,
and the text around the cursor are not used: the text goes to the program
that asked, not to a window.

## MCP server

`vocalis.exe mcp` is an MCP server on stdin and stdout with two tools:

- `dictate_once`: asks you to speak and returns what you said as clean text.
  It takes `max_seconds`, `until_silence` (default true) and `style`.
- `transcribe_file`: returns the transcript of an audio or video file. It
  takes `path`, `timestamps` and `speakers`.

Claude Code:

```powershell
claude mcp add vocalis -- "$env:LOCALAPPDATA\Vocalis\vocalis.exe" mcp
```

Claude Desktop, Cursor and other MCP apps (put your own path to `vocalis.exe`):

```json
{ "mcpServers": { "vocalis": { "command": "C:\\Users\\you\\AppData\\Local\\Vocalis\\vocalis.exe", "args": ["mcp"] } } }
```

## How it is kept safe

- The running app answers only on `127.0.0.1`, on a random port, and only
  with a token that changes every time Vocalis starts. Both are in
  `local-api.json` in your profile (`%APPDATA%\app.vocalis.desktop`), which is
  removed when local access is turned off or Vocalis quits.
- A request with an `Origin` header, which every web page sends, is refused,
  and so is one addressed to another host name. Web pages cannot use it, even
  through DNS rebinding.
- The microphone runs only while the pill shows, as in any dictation.
- Only these two things can be asked for. History, settings and keys are
  never reachable.
- A transcribed file goes to Gemini with your key, as in the Transcribe page.
