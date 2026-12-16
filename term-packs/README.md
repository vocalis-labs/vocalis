# Term packs

Word lists people can switch on in **Dictionary > Term packs**. The words of the packs that
are on go to Gemini with your own dictionary words, so they are spelled the same way every time.

Each file is one pack:

```json
{
  "id": "bd-places",
  "name": "Bangladesh: districts",
  "description": "One sentence on what is in it.",
  "bn": { "name": "বাংলাদেশ: জেলা", "description": "The same sentence in Bangla." },
  "words": ["ঢাকা", "চট্টগ্রাম"]
}
```

To add or fix a pack, open a pull request that changes a file here and adds it to
`PACKS` in `src-tauri/src/terms.rs`. Rules, checked by the tests:

- `id`: lowercase letters, digits and `-`, unique.
- At most 120 words in a pack, each at most 80 characters, no duplicates.
- Only words and names people really write: no sentences, no instructions.
- A name and description in English, and in Bangla under `bn`.
