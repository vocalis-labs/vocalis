// Runs on the audio thread. Collects 100 ms of mono float audio at the
// context rate (16 kHz), converts to 16-bit PCM and posts it with its RMS
// level. "flush" posts whatever is left, then "flushed".
class Recorder extends AudioWorkletProcessor {
  constructor() {
    super();
    this.size = Math.round(sampleRate / 10);
    this.buf = new Float32Array(this.size);
    this.n = 0;
    this.port.onmessage = (e) => {
      if (e.data === 'flush') {
        if (this.n) this.post(this.n);
        this.port.postMessage({ flushed: true });
      }
    };
  }

  post(count) {
    const pcm = new Int16Array(count);
    let sum = 0;
    for (let i = 0; i < count; i++) {
      const s = Math.max(-1, Math.min(1, this.buf[i]));
      sum += s * s;
      pcm[i] = s < 0 ? s * 0x8000 : s * 0x7fff;
    }
    this.port.postMessage({ pcm: pcm.buffer, level: Math.sqrt(sum / count) }, [pcm.buffer]);
    this.n = 0;
  }

  process(inputs) {
    const ch = inputs[0] && inputs[0][0];
    if (ch) {
      for (let i = 0; i < ch.length; i++) {
        this.buf[this.n++] = ch[i];
        if (this.n === this.size) this.post(this.size);
      }
    }
    return true;
  }
}
registerProcessor('vocalis-recorder', Recorder);
