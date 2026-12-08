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

## AI Hand Tracking (2026-12-07)

`WEAVECRAFT_HANDS_BUNDLE=<hand_landmarker.task> cargo test -p weavecraft-ai-burn hands -- --nocapture`
(the test profile, other tests running beside it): ten runs of each graph after one warm-up run,
on a fixed pattern, including the copy of the result back from the device. Machine: Intel Core
i9-12900K, NVIDIA GeForce RTX 4090.

| Run | Graphics card (ms) | Processor (ms) |
|---|---|---|
| Palm graph (192 × 192), looks for new hands | 6.9 | 124.4 |
| Hand graph (224 × 224), one hand | 9.0 | 71.7 |
| Hand graph, two hands in one run | 18.7 | 175.5 |

While hands are followed only the hand graph runs; the palm graph runs when none is followed, and
on every third picture while fewer are followed than asked for. So on this card a picture costs
about 9 ms with one hand and 19 ms with two, plus 7 ms when the palm graph looks. Reading two hands
in one run saves nothing over two runs. Not measured: smaller graphics cards (this is a fast one),
the cropping of the camera picture on the processor before each run, and the whole path from camera
to cursor, which the design wants under 80 ms. On the processor the model is too slow to steer by.

## AI Face Tracking (2026-12-08)

`WEAVECRAFT_FACES_BUNDLE=<face_landmarker.task> cargo test -p weavecraft-ai-burn faces -- --nocapture`
(the test profile, other tests running beside it), measured as for the hands above, on the same
machine (the builder's).

| Run | Graphics card (ms) | Processor (ms) |
|---|---|---|
| Face detector (128 × 128), looks for new faces | 4.7 | 32.3 |
| Face graph (256 × 256), one face | 11.0 | 104.8 |

While a face is followed only the face graph runs, so a live picture costs about 11 ms on this card
with one face, plus 5 ms when the detector looks. On the processor a frame takes over 100 ms: the
Face Tracker's box and the AI Faces layers then update a few times a second, and the planar tracker
follows the face between results. Not measured: smaller graphics cards and the whole path from
camera to controls.
