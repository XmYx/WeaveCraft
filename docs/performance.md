# Performance

Measured, never claimed (docs/SPEC.md §12). Each entry says how it was measured.

## Audio nodes on live input (2026-12-04)

`weavecraft-cli live-bench --block 128 --seconds 2` (release build): every audio-clock node that takes audio, fed live input (noise, two channels) through a Live Audio In node into the output, 58 nodes. The budget is one 128-frame block at 48 kHz, 2667 µs; a node is within it when its slowest block is. Measured on the shared Linux build machine while other builds ran (load average about 11), so the slowest blocks are pessimistic.

**Result: 58 of 58 nodes within budget.** The twelve slowest:

| Node | Average (µs) | Slowest block (µs) | Average load |
|---|---|---|---|
| `spectral.pitch` | 262.7 | 1061.1 | 9.9% |
| `spectral.live_split` | 68.1 | 563.4 | 2.6% |
| `fx.fft_filter` | 3.7 | 165.3 | 0.1% |
| `spectral.live_dialogue` | 14.7 | 65.8 | 0.5% |
| `spectral.live_denoise` | 14.3 | 64.0 | 0.5% |
| `fx.convolution_reverb` | 16.5 | 54.9 | 0.6% |
| `spectral.freeze` | 12.4 | 52.7 | 0.5% |
| `fx.parametric_eq` | 0.6 | 50.1 | 0.0% |
| `fx.graphic_eq_30` | 0.7 | 45.7 | 0.0% |
| `fx.denoise` | 8.3 | 38.8 | 0.3% |
| `fx.pitch_shifter` | 13.9 | 32.7 | 0.5% |
| `fx.voice_pitch` | 8.9 | 30.1 | 0.3% |

Every other node averages under 1% of the block. The slowest blocks of the spectral nodes are their FFT frames, which fall on some blocks only. A quiet-machine run and the 30-minute no-xrun run on a device (SPEC §12) are still to do.
