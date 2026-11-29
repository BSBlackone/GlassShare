// GlassShare – a néző mikrofonjának 10 ms-os (480 minta) darabolása 48 kHz-en
class GsMic extends AudioWorkletProcessor {
  constructor() { super(); this.b = new Float32Array(480); this.n = 0; }
  process(inputs) {
    const c = inputs[0] && inputs[0][0];
    if (!c) return true;
    for (let k = 0; k < c.length; k++) {
      this.b[this.n++] = c[k];
      if (this.n === 480) { this.port.postMessage(this.b, [this.b.buffer]); this.b = new Float32Array(480); this.n = 0; }
    }
    return true;
  }
}
registerProcessor('gs-mic', GsMic);
