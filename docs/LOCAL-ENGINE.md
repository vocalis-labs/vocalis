# Speech to text on this PC

Vocalis normally sends your voice to Gemini. With **Settings > Speech to text >
On this PC** it writes your voice on your own computer instead: with
[whisper.cpp](https://github.com/ggml-org/whisper.cpp) and OpenAI's Whisper
models for every language, and with
[sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) and smaller models made
for one language (English and Bangla) where those are better. Gemini stays the default; the local engine is for people who want the
recording to stay on their PC, who are offline, or who have no API key.

## What changes

| | Gemini (default) | On this PC |
|---|---|---|
| Where the recording goes | Gemini, with your key | Nowhere: written on your PC |
| Internet and API key | Needed | Not needed |
| Words while you talk | Yes (live caption, hands-free typing) | No: written after you stop |
| Clean-up and translation | Gemini | The writing model, given the **text** only, when you have a key; without one the words are typed as heard |
| Languages | 100+ | 99 (Whisper's list); measured good for English and Bangla |
| File transcription, Ask Mode, commands | Gemini | Gemini |

## Automatic

**Settings > Speech to text > Automatic** uses Gemini as usual, live caption
included. The same recording is written on this PC instead when Gemini:

- cannot be reached (no internet),
- is out of quota or refuses the key,
- fails on its side, or
- has not answered 10 seconds after you stop.

The recording still went to Gemini first; once Gemini fails, it goes nowhere
else. History marks such a dictation with the engine `local-fallback`. When
Gemini could not be reached at all, the text is typed as heard; otherwise the
writing model tidies the local text as in a local dictation. Without a Gemini
key, Automatic writes everything on this PC. It needs a downloaded model; with
none, a failure is reported as it is with Gemini. Spoken commands still need
Gemini. The local model is loaded only when it is needed, so Automatic costs no
memory while Gemini works.

Leaving On this PC or Automatic for Gemini keeps the downloaded files;
Settings then shows how much space they take and a button that deletes them.

A spoken command is written on your PC first; only its text goes to the
writing model. If the local engine cannot write a dictation (the model is not
downloaded, say), Vocalis shows the error. It never sends the recording to
Gemini instead.

## Several languages

With more than one language chosen, the smallest downloaded Whisper model
first listens to up to 10 seconds of the dictation. It picks which of *your*
languages is spoken, never any other. Left to itself, Whisper picks from 99
languages and hears Bangla as Hindi, Assamese or Japanese. The dictation then
goes to the model that writes that language best:

- Bangla: the Bangla model, even when you picked a Whisper model under
  Advanced. Whisper writes Bangla in other scripts (measured).
- Hindi and Arabic: Omnilingual when it is downloaded.
- Any other language: the model you chose or Automatic chose, with the
  language set rather than guessed.

Settings asks for every download this needs: for Bangla and English, the
Bangla model and the Whisper model suggested for this PC. Whisper leans to
English, its largest training language, so English is chosen only when
Whisper is at least 97% sure.

Before writing, the recording gets the same treatment it gets for Gemini.
Hum below 120 Hz is filtered out, and quiet speech is brought up to a steady
level.

## Speech detector for pauses

Hands-free recordings stop after a chosen silence, and with "Type while I
speak" each sentence is typed at a pause. By default a pause is a stretch
quieter than the recording's own quiet floor. That works everywhere, but a fan,
typing or music near the microphone counts as speech.

**Settings > Hear pauses by > Speech detector** uses Silero VAD v4 (MIT,
0.6 MB) instead. It runs on the sherpa-onnx runtime: about 20 MB to download in
all, or 0.6 MB when a specialist model already brought the runtime. Nothing is
added to the installer, and nothing is downloaded unless it is chosen. It is
loaded when a hands-free recording starts, judges each 50 ms of audio, and is
freed with the recording. Without it (not downloaded, or it fails to load),
loudness decides as before.

Its verdict counts only once it has heard speech in the recording. In a real
room with a voice reaching the microphone below the room's noise, Silero heard
no speech at all while loudness and Whisper did. Taken at its word, it would
have stopped the speaker as if they had said nothing. Until it hears speech,
loudness decides.

Measured on 68 pairs of clips (FLEURS Bangla and the English set), each pair
joined by a 1.5 s pause and followed by 4 s of quiet, with the app's own
pause logic. Errors counted:

- stopping before the speech ended;
- not stopping within 1.5 s of the chosen 2 s;
- not splitting the sentences at the pause;
- cutting inside a word.

| Noise | Loudness | Speech detector |
|---|---|---|
| none | 0 | 1 |
| pink noise, 10 dB below speech | 3 | 9 |
| pink noise, as loud as speech | 71 | 13 |
| pink noise, 6 dB above speech | 80 | 87 |
| a distant voice (−26 dB) in faint noise | 38 | 35 |
| keyboard-like clicks | 117 | 8 |
| clicks and pink noise | 118 | 22 |
| **all** | **427** | **175** |

That is 59% fewer errors. Steady noise louder than the voice defeats both.
The 8-bit version of the model (213 KB) did worse than the full one, so the
full one is used. Loudness stays the default: it needs no download and does as well in a
quiet room.

## Models

**You do not need to choose.** Vocalis picks one model for your languages
and this PC and shows it as a single download (for Bangla and English, the
28 MB Bangla model; for English alone, Moonshine tiny; otherwise the
Whisper model this PC runs well). Choosing "On this PC" starts that
download by itself. If you chose a model yourself that writes one of your
languages poorly, Settings says so and offers the right one. The list below
is under "Advanced: choose a model yourself", for people who want to pick.

For every language:

| Model | Download | Good for |
|---|---|---|
| Whisper tiny | 31 MB | Very old PCs. Makes more mistakes. |
| Whisper base | 57 MB | Most PCs. The suggestion unless the PC is recent. |
| Whisper small | 181 MB | The most accurate. Suggested with AVX2, 8+ threads and 8 GB of memory. |

The first Whisper download adds its engine, about 2 MB, built for your
processor (AVX2, AVX or SSE4.2).

For one language, faster and more accurate:

| Model | Download | Language |
|---|---|---|
| Moonshine tiny | 42 MB | English. As accurate as Whisper base and about 9 times faster. |
| Vosk small | 28 MB | Bangla, in Bangla letters. Whisper cannot write Bangla (see below). |

The first of these adds their engine, sherpa-onnx with onnxruntime, about 18 MB.

Most accurate, for strong PCs, and more languages:

| Model | Download | Good for |
|---|---|---|
| Parakeet v3 | 641 MB | English and 24 European languages. The most accurate for English, and the best at question marks. |
| Whisper turbo | 547 MB | Whisper's most accurate model, for languages other than English. Slow on a processor. |
| Omnilingual | 349 MB | 1,600 languages, for those Whisper does not know. Slower, and weak for Bangla. |

A model that needs more memory than the PC has is not offered for download,
and none is loaded when free memory is short (a model needs about half its
size again on top of its files), so a weak PC is never pushed into swapping.

**Automatic** (the default choice) picks among the downloaded models by the
languages you chose under Language: Bangla among them goes to the Bangla
model (or Omnilingual without it); English alone goes to Parakeet, else to
Moonshine, or to Whisper small on a PC that runs it and has it; only Parakeet's
European languages go to Parakeet; a language Whisper does not know goes to
Omnilingual; anything else goes to Whisper (turbo, when downloaded, for
languages other than English). Settings shows, for each of your
languages, how the model in use writes it: good or poor (measured), not
measured (try it with your voice), not written here, or, for a one-language
model, in that model's own letters. With Bangla and English both chosen,
Automatic uses the Bangla model, which writes English words in Bangla
letters; for speech that mixes the two, choose a Whisper model or Gemini. You
can also choose one model yourself, and deleting the last model that needs an
engine deletes the engine too. Settings shows the suggestion for your PC and
a **Test speed** button that times 10 seconds of speech.

Quality Lab compares **On this PC** with the Gemini engines on your own
corrected dictations once a local model is downloaded.

The models are the quantized (q5_1) files from
[ggerganov/whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp) on
Hugging Face, pinned to one commit. The engine is built by Vocalis from
whisper.cpp tag `b5907` and published on the
[`whisper-runtime-b5907-2`](https://github.com/vocalis-labs/vocalis/releases/tag/whisper-runtime-b5907-2)
release. That build adds language detection to the exports. Vocalis 1.35.0
fetches it by itself for anyone who already has a Whisper model.

The one-language models and their engine are on the
[`local-models-1`](https://github.com/vocalis-labs/vocalis/releases/tag/local-models-1)
release, with their licences: sherpa-onnx 2.0.4 (Apache-2.0) built with the
static C runtime, onnxruntime 1.28.2 (MIT), Moonshine tiny English (MIT,
Useful Sensors), and alphacep's small streaming Bangla model (Apache-2.0)
with its encoder's matrix weights quantized to 8 bits (91 MB to 26 MB, same
accuracy and speed). The larger ones are on
[`local-models-2`](https://github.com/vocalis-labs/vocalis/releases/tag/local-models-2):
Parakeet TDT 0.6B v3 (CC-BY-4.0, NVIDIA) and Omnilingual ASR 300M CTC v2
(Apache-2.0, Meta), as sherpa-onnx exported them in 8 bits; Whisper turbo
(q5_0) comes from the same pinned Hugging Face commit as the other Whisper
models. `scripts/local-models/prepare.py` rebuilds every file of both releases
bit for bit from its pinned source.

## Safety

- Every file has its size and SHA-256 written into Vocalis
  (`src-tauri/src/local.rs`). A download is written to a `.part` file, checked
  and only then put in place; a file that does not match is discarded.
- The engine is checked again before every load; a model is checked again
  whenever its size or time on disk changes.
- Files live in `%LOCALAPPDATA%\app.vocalis.desktop\local`, which only your
  Windows account can write to. The engine is loaded by its full path, and
  Windows looks for its dependencies only in that folder and System32.
- The Whisper engine is one self-contained file: whisper.cpp's ggml library and
  the C runtime are linked in, so it needs no Visual C++ Redistributable and
  imports only KERNEL32 and ADVAPI32. The sherpa-onnx engine is two files
  built the same way (sherpa-onnx imports onnxruntime and KERNEL32;
  onnxruntime only Windows' own libraries), loaded onnxruntime first. There is
  no GPU code.
- Before using an engine, Vocalis checks that it is the version its settings
  structures were written for, and the tests check those structures' layout.
- A cut-off download continues where it stopped. Downloads use HTTPS only, and
  Vocalis checks free disk space first.

## Using little of your PC

- The model loads when you start talking (so writing starts at once when you
  stop) and leaves memory 5 minutes after the last dictation.
- It uses half the processor threads Windows lets Vocalis run on, at most 4
  (both engines).
  A PC with 2 cores and 4 threads uses 2; one with 2 threads uses 1. This is
  measured, not only polite: whisper.cpp's threads wait for each other by
  spinning, and when they fill every processor any other work stalls them
  all. Limited to 2 processors, 2 threads took over 60 seconds for what 1
  thread wrote in 2.2; with half the processors free, 2 threads on 4 took
  1.2 seconds and 4 on 12 took 0.6.
- Whisper listens in 30-second windows. For a short dictation Vocalis gives it
  a shorter window (at least about 10 seconds), which made base and small
  about three times faster with the same accuracy in our measurements. Tiny
  repeats itself with a short window, so it always gets the full one. If the
  text ever ends by repeating a phrase, the dictation is written again with the
  full window.
- Your dictionary words are given to Whisper so it spells names your way.

## Measurements

80 two-second English recordings (20 sentences, two Windows voices, said as
statements and as questions), on an Intel Core i5-14400 with 4 threads:

| Model | Word error rate | Time per recording |
|---|---|---|
| tiny (full window) | 3.3% | 0.61 s |
| base (full window) | 1.4% | 1.42 s |
| base (shorter window) | 1.6% | 0.45 s |
| small (full window) | 0.0% | 5.39 s |
| small (shorter window) | 0.0% | 1.74 s |

A 12-second recording of five sentences took base 1.7 s and small 5.7 s with 2
threads. A weak PC is several times slower, which is why base is the usual
suggestion. Synthetic voices are easier than real ones, and accuracy differs a
lot by language: try it with your own voice, and keep Gemini for languages
where the local engine is not good enough for you.

Moonshine tiny on the same 80 recordings, 2 threads: 1.9% word error rate,
0.05 s per recording, 0.9 s to load.

Bangla, 30 real recordings from the FLEURS test set (`bn_in`, dev split),
punctuation removed before scoring:

| Model | Word error rate | Character error rate | Note |
|---|---|---|---|
| Whisper base | 111% | 108% | Writes Bangla in Latin letters |
| Whisper small | 110.5% | 107.8% | Writes Devanagari |
| Vosk small, original | 19.3% | 5.8% | |
| Vosk small, all of it 8-bit | 19.8% | 5.4% | 3.7 times slower |
| Vosk small, matrix weights 8-bit | 19.1% | 5.8% | Same speed, 26 MB encoder: the one Vocalis uses |

Through Vocalis, the Bangla model took 0.3 to 0.6 s per recording on 2
threads and 3.7 s to load, so it loads when you start talking. It writes
English words said within Bangla in Bangla letters.

The larger models, on the same recordings:

| Model | English word error | Questions marked | Bangla word / character error | Speed |
|---|---|---|---|---|
| Parakeet v3 | 0.0% | 30 of 40 | (not a Bangla model) | 0.35 s per English recording, 2 threads |
| Whisper turbo | 0.0% | 15 of 40 | 110% / 88% (Devanagari) | 9.6 s per English recording, 4 threads |
| Omnilingual | | | 36% / 10% (clean recordings) | about 0.4 times real time, 2 threads |
| Whisper small, for comparison | 0.0% | 8 of 40 | 110% / 108% | 5.4 s (full window), 4 threads |

Through speakers and a microphone, Omnilingual got most words of a Bangla
sentence wrong that the Bangla model wrote correctly, so Settings calls its
Bangla poor; Automatic uses it for Bangla only when the Bangla model is not
downloaded, since Whisper does worse.

Turbo's large encoder makes it slower than small on a processor with the same
English accuracy, so Automatic uses it only for other languages, where the
large model is known to be stronger.

### Offline clean-up: measured, not added

The roadmap planned an optional offline clean-up with a small language model.
Qwen3.5 0.8B and 2B (Q4_K_M, llama.cpp) were asked to punctuate the Bangla
model's 30 raw outputs and 10 English lines with fillers and self-corrections,
and each answer was checked: only punctuation, letter case and filler words
may change.

| Model | Bangla kept every word | What it added | English kept every word | Time per sentence |
|---|---|---|---|---|
| Qwen3.5 0.8B | 20 of 30 | only a final "।", no commas | 9 of 10 | about 5 s (Bangla), 2.7 s (English) |
| Qwen3.5 2B | 17 of 30 | a few commas | 9 of 10 | about 11 s (Bangla), 5.5 s (English) |

Without the check, the 0.8B model changed words in 23 of 30 Bangla sentences
and once dropped "I think". The local English models already punctuate, so
the clean-up would add a 0.5 to 1.3 GB download and seconds per dictation for
a full stop. Instead, Bangla text from the models that write no punctuation
(the Bangla model and Omnilingual) gets its sentence end by a plain rule: a
question mark after কি, কী or নাকি, else "।". With a key, the writing model
still tidies the text.

### Gemma 4 as one model: measured, not added

The roadmap planned to try one model that hears and tidies at once. Gemma 4
E2B (instruction-tuned, Q4_0 with its 8-bit audio encoder, 3.2 GB of files,
llama.cpp b13435 on the processor only, 6 threads, thinking off) was asked
to write the same 30 Bangla recordings in Bangla script. Digits were
counted the same in either script.

| Model | Word error rate | Character error rate | Time per recording | Download |
|---|---|---|---|---|
| Gemma 4 E2B | 26.5% | 8.4% | 3.1 s | 3.2 GB (3.4 GB in memory) |
| Vosk small, the Bangla model Vocalis uses | 18.5% | 5.2% | 0.56 s | 29 MB |

Gemma ended every sentence with "।" and put commas in 10 of 30, which the
Bangla model does not, but it got more words wrong, took six times as long
and its download is a hundred times larger, past what a weak PC can carry. Its audio
input is still marked experimental in llama.cpp, and the command-line tool
crashed on audio, so only the server worked. Vocalis keeps the Bangla model
and the plain sentence-end rule; Gemini still tidies when there is a key.

### Word-level vote: measured, not added

The roadmap planned to line up the words of two or more engines and keep,
for each word, the one most of them wrote. It was tried offline on the same
30 Bangla recordings, with the Bangla model's words as the backbone:

| Engines voting | Word error rate |
|---|---|
| The Bangla model alone | 18.5% |
| Bangla model and Gemma 4 E2B | 18.5% |
| Bangla model, Gemma 4 E2B and Omnilingual | 17.6% |

Two engines cannot outvote each other, so the pair gained nothing, and
Vocalis's live and recording passes are such a pair, from the same family of
models. Three engines cut errors by 4.9%, under the 5% the roadmap asked
for, while running three models for every dictation, one of them a 3.2 GB
download. Vocalis keeps one engine per dictation, with the recording
deciding when the live text is incomplete.

### Real voices

Recordings from [FLEURS](https://huggingface.co/datasets/google/fleurs) (CC
BY 4.0): each sentence is read by a real person on their own microphone,
across 14 languages. Each was tested three ways:

- as recorded;
- **noisy**: three other people talking 8 dB below the speaker, plus hiss;
- **bad mic**: phone-band, room echo, mains hum, and 24 dB too quiet.

Word error rate (character error rate for Chinese and Japanese), 8
recordings per language, models as Vocalis ships them, 4 threads on an
i5-14400:

| Language | Whisper base | Whisper small | Omnilingual | Parakeet | One-language model |
|---|---|---|---|---|---|
| Bangla | 115% | 113% | 39% | – | **19%** (Bangla model) |
| English | 11% | 12% | 18% | **8%** | 12% (Moonshine) |
| Hindi | 102% | 56% | **34%** | – | – |
| Urdu | 60% | **41%** | 87% | – | – |
| Arabic | 53% | 27% | **18%** | – | – |
| Spanish | 9% | **3%** | 5% | 16% | – |
| French | 31% | 11% | 23% | **6%** | – |
| German | 16% | 6% | 22% | **4%** | – |
| Russian | 25% | 21% | 30% | **12%** | – |
| Portuguese | 14% | 8% | 18% | 8% | – |
| Chinese | 27% | **14%** | 20% | – | – |
| Japanese | 19% | **9%** | 26% | – | – |
| Indonesian | 37% | 20% | **17%** | – | – |
| Turkish | 37% | **18%** | 27% | – | – |

Noise hurts every model, the small ones most. In background talk English
went from 12% to 56% with Moonshine, 36% with Whisper base, 22% with Whisper
small and 21% with Parakeet. With the bad microphone it was 69%, 57%, 34% and
15%. Parakeet held up best in every European language. Settings calls a
language good with a model up to 20% here, fair below 35%, and poor above.

What was tried and dropped:

- Bangla-trained Whisper small models (`bangla-speech-processing/BanglaASR`
  and `anuragshas/whisper-small-bn`, converted to CTranslate2). They made
  43% and 51% word errors on the 30 Bangla recordings above, against the
  Bangla model's 18.5%, at 3.2 s against 0.56 s.
- Noise removal before writing (GTCRN, 0.5 MB, and DPDFNet2, 10 MB, from
  sherpa-onnx). Neither helped in background talk (Bangla 56% → 56% and 60%).
  Both made clean English worse (12% → 23% and 19%), and DPDFNet silenced
  the quiet recordings.

What was kept, on 40 recordings each of Bangla and English:

| | Bangla model | Moonshine |
|---|---|---|
| As recorded | 18.4% → 18.8% | 9.5% → 10.3% |
| Noisy | 39.2% → 40.3% | 43.1% → 36.2% |
| Bad mic | 80.1% → 58.7% | 71.5% → 74.0% |

That is hum filtering and a steady level, before → after.

Which language is spoken, among Bangla and English, by Whisper tiny in 0.26 s
(base: 0.6 s, no more accurate):

| | Bangla right | English right |
|---|---|---|
| As recorded | 40 of 40 | 40 of 40 |
| Noisy | 35 of 40 | 40 of 40 |
| Bad mic | 37 of 40 | 40 of 40 |

That is with English chosen only at 97% or more; plain "most likely" took
noisy Bangla for English 12 times in 40.

For someone who speaks Bangla and English with Whisper small picked, before
(Whisper alone, guessing the language) and after (detection, Bangla model for
Bangla):

| | Bangla | English | Time per dictation |
|---|---|---|---|
| Before, as recorded | 113% | 12% | 8.3 s (Bangla) |
| After, as recorded | 18.7% | 4.7% | 0.7 s / 1.2 s |
| After, noisy | 45.5% | 13.3% | 1.1 s / 1.3 s |
| After, bad mic | 64.7% | 31.3% | 0.8 s / 1.2 s |

The "before" row is the 8 recordings per language above. The "after" rows
are 40 each.

## Rebuilding the engines

`scripts/whisper-runtime/build.ps1` builds the three engine files from a
whisper.cpp checkout with Visual Studio 2022 and CMake, and prints their
SHA-256. Updating whisper.cpp means rebuilding, publishing a new
`whisper-runtime-<tag>` release, and updating `WHISPER_TAG`, the hashes in
`local.rs` and the structures in `whisper.rs` (the layout test checks them).
