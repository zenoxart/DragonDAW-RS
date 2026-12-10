# Mastering

The Mastering tab: the master chain as a signal flow with gain reduction, loudness (LUFS, true peak, LRA), the spectrum, a reference track comparison with loudness-matched A/B, and album projects with loudness matching, an analysis of every song against the reference and a match assistant.

## How it works

**Loudness (ITU-R BS.1770-4 / EBU R128).** Each channel is K-weighted (a +4 dB high shelf around 1.68 kHz and a 38 Hz
high-pass, coefficients derived for any sample rate) and squared; 100 ms blocks give energies $z_j$. Loudness of a
window is

$$L = -0.691 + 10\log_{10}\sum_c z_c\ \ \text{LUFS}$$

*Momentary* uses the last 400 ms (4 blocks), *short-term* the last 3 s (30 blocks). *Integrated*: 400 ms windows with
75 % overlap, an absolute gate at −70 LUFS, then a relative gate 10 LU below the loudness of what passed; the result is
the loudness of the windows that pass both. In real time the windows go into a 0.1 LU histogram (−70 … +10 LUFS, count
and energy per bin), so the gated value costs the same however long the song runs.

**True peak.** 4× oversampling with a windowed-sinc polyphase interpolator (12 taps per phase, raised-cosine window);
the largest $|$sample$|$ of the interpolated signal in dBTP. It catches peaks between samples that a converter will
produce.

**Reference comparison.** Loudness (integrated, short-term maximum, loudness range), RMS, sample and true peak, crest
factor and PLR (peak to loudness ratio), stereo width and correlation, and a third-octave tonal balance. The balance is
measured relative to each signal's own loudness, so it compares the *shape* of the spectra, not their level.

**Album analysis.** In album projects, *Analyse album* renders the album once (each song through its own channel, the
album bus and the master chain) and measures every song like the reference comparison does: LUFS, short-term maximum,
LRA, RMS, true peak, crest factor, PLR, side/mid level, correlation and the level of six ranges (sub, bass, low mids,
mids, presence, air – each relative to the song's own loudness). The table shows the reference, the album median and
every song; *Δ to target* shows the differences, and values outside the assistant's range are marked.

**Match assistant.** It builds each song its own chain with only what that song needs to come closer to the target, for
every value further away than the *range* (± dB): an EQ band per range that is off, a limiter (crest factor too high)
or a transient shaper (too low) for dynamics, an imager or utility for the width, a gain for the level. *Strength* is
how much of the difference it corrects. Modes:

| Mode | Target |
|---|---|
| Match the reference | the reference's values |
| Album glue | the album median – songs come closer to each other, no reference needed |
| Halfway | halfway between the album median and the reference |

The EQ bands are fitted together (a shelf also moves its neighbours), dynamics come first so the EQ sees the result.
Each song's level evens out against the album median; the album as a whole moves to the reference's loudness with one
gain on the album bus, before the master chain. The chain is then rendered and checked: the slope of the transient
shaper and what the master chain changes on the level are learned from that and corrected once more. Changing mode,
range, strength or what it may touch re-plans instantly; *keep* leaves a song as it is. Everything is one undo step;
*Remove chains* takes the inserts out again (they are named "Album match · …").

[Export](../export/README.md) · [Manual](../README.md)
