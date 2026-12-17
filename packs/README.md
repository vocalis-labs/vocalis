# Recipes

A recipe is a Mode shared as a small JSON file: how Vocalis writes in some
kind of app or document. Settings > Modes > Recipes lists the ones in this
folder and imports others from a file. Every Mode can be saved as a recipe
with its "Save as recipe" button.

A recipe holds no code. Importing one fills in a Mode, through the same
checks as a Mode saved in Settings, after the person has seen everything it
sets. It never picks the model, the shortcut or how text is inserted.

## Format

```json
{
  "vocalisRecipe": 1,
  "name": "Meeting notes",
  "description": "Rambling meeting talk turned into short bullet points.",
  "style": "formal",
  "instructions": "Write notes as short bullet points ...",
  "examples": [{ "said": "what was said", "written": "what should be written" }],
  "words": ["Vocalis"],
  "apps": [{ "match": "Notion.exe", "field": "process" }],
  "outputLanguage": "bn",
  "bnAddress": "apni",
  "bnForm": "cholito",
  "englishWords": "native",
  "pressEnter": false,
  "askFirst": false
}
```

Only `vocalisRecipe` and `name` are needed. The rest:

| Field | What it takes |
|---|---|
| `name` | up to 60 characters |
| `description` | up to 200 characters, shown before importing |
| `style` | `auto`, `formal`, `casual`, `code`, `brief` or `verbatim` |
| `instructions` | words to the writing model, used only in this Mode |
| `examples` | up to 3, each `said` and `written` up to 300 characters |
| `words` | up to 100 words to spell right, each up to 60 characters |
| `apps` | where the Mode applies: `match` is part of the app's file name (`field: "process"`) or of the window title (`field: "title"`) |
| `outputLanguage` | `as-spoken`, `en`, `bn`, `banglish`, `hinglish` or `roman-urdu` |
| `bnAddress`, `bnForm`, `englishWords` | Bangla settings: `apni`/`tumi`/`tui`, `cholito`/`sadhu`, `native`/`translate` |
| `pressEnter`, `askFirst` | `true` to press Enter after the text, or to show it first |

The instructions and examples together are at most 1,000 characters: they
become the Mode's instructions.

## Adding one

1. Write the file here, named in lower case with hyphens (`legal-notice.json`).
2. Add it to `BUNDLED` in `src-tauri/src/recipes.rs`.
3. Run `cargo test`: every recipe in this folder is checked.
4. In the pull request, say what you dictated to test it and what came out.
   Try a sentence that stops halfway too: a recipe must not finish it.

Ask for as few changes as the job needs, and test before setting a style. A
recipe can invite the writing model to make up what was not said, most of all
when the end of a recording is unclear. Measured on the bundled commit-message
recipe, with recordings whose last words were hard to hear (6 takes each):

| Recipe | Takes with a made-up cause |
|---|---|
| No Mode | 0 of 6 |
| "Write a commit message", Code style | 5 of 6 |
| Few changes, Code style | 2 of 6 |
| Few changes, no style (shipped) | 0 of 6 |

Instructions should only shape the writing. A recipe that tries to make the
writing model ignore its rules, add links or text that was not said, or
reach out anywhere is not accepted.
