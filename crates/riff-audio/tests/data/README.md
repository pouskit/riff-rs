# Test fixtures

1 kHz sine wave, 1 s, mono, 44.1 kHz, generated locally on 2026-11-02 using FFmpeg 9.0.2 (nothing downloaded). Synthetic signal with no copyright holder: CC0-1.0.

| File | Command |
|---|---|
| `tone.flac` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=1" -c:a flac tone.flac` |
| `tone.mp3` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=1" -c:a libmp3lame -b:a 64k tone.mp3` |
| `tone.ogg` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=1" -c:a libvorbis -q:a 1 tone.ogg` |
| `tone.m4a` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=1" -c:a aac -b:a 64k tone.m4a` |

Opus, generated the same way on 2026-12-23 with FFmpeg and libopus, 48 kHz, same license:

| File | Content | Command |
|---|---|---|
| `tone.opus` | 1 s, mono | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=48000:duration=1" -c:a libopus -b:a 64k -bitexact tone.opus` |
| `tone.webm` | same, several clusters | same with `-cluster_time_limit 200` |
| `copied.opus` | first timestamp above 0 | `ffmpeg -i tone.webm -c copy -bitexact copied.opus` |
| `two_streams.opus` | two interleaved tracks | `ffmpeg -i tone.opus -i stereo.opus -map 0:a -map 1:a -c copy -page_duration 200000 -bitexact two_streams.opus` |
| `stereo.opus` | 1 s, 1 kHz left, 500 Hz right | `ffmpeg -f lavfi -i "aevalsrc=0.2*sin(2*PI*1000*t)\|0.2*sin(2*PI*500*t):s=48000:d=1" -c:a libopus -b:a 64k -bitexact stereo.opus` |
| `surround.opus` | 1 s, 5.1: same front left and right, 3 kHz center, the rest silent | `ffmpeg -f lavfi -i "aevalsrc=0.2*sin(2*PI*1000*t)\|0.2*sin(2*PI*500*t)\|0.2*sin(2*PI*3000*t)\|0*t\|0*t\|0*t:s=48000:d=1:c=5.1" -c:a libopus -b:a 128k -bitexact surround.opus` |
| `short_frames.webm` | 0.3 s, mono, 2.5 ms frames | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=48000:duration=0.3" -c:a libopus -b:a 64k -frame_duration 2.5 -application lowdelay -bitexact short_frames.webm` |

`tone_video.mp4`: non-fragmented two-track mp4 (static gray 64x64 H.264 video and 1 kHz stereo AAC audio), 6 s, 41,640 bytes, moov at start, interleaved tracks. Same origin and license as above.

`ffmpeg -f lavfi -i "color=c=gray:s=64x64:r=10" -f lavfi -i "sine=frequency=1000:sample_rate=44100" -t 6 -c:v libx264 -tune stillimage -preset veryslow -crf 40 -pix_fmt yuv420p -c:a aac -b:a 48k -ac 2 -movflags +faststart tone_video.mp4`

`hls/`: 3 s stereo 1 kHz sine wave in fMP4 AAC 32 kbit/s segments (`init.mp4`, `seg0..3.m4s`) and its `tone.m3u8` playlist, matching the structure of SoundCloud HLS streams. Same origin and license as above. EXTINF durations: 1.021678 / 0.998458 / 0.998458 / 0.023220 s.

`ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=3" -ac 2 -c:a aac -b:a 32k -f hls -hls_time 1 -hls_segment_type fmp4 -hls_fmp4_init_filename init.mp4 -hls_segment_filename "seg%d.m4s" -hls_playlist_type vod tone.m3u8`

Gapless junction, generated on 2026-12-24 with FFmpeg 9.1 and `-f lavfi`, 48 kHz mono, same license: `half_a.*` and `half_b.*` are the two halves of one 1 s sine at 997 Hz (`T` = 0 for `a`, 0.5 for `b`).

| File | Command |
|---|---|
| `half_*.mp3` | `ffmpeg -f lavfi -i "aevalsrc=0.3*sin(2*PI*997*(t+T)):s=48000:d=0.5" -c:a libmp3lame -b:a 64k -bitexact` |
| `half_*.m4a` | same source with `-c:a aac -b:a 64k -bitexact` |
| `half_*.opus` | same source with `-c:a libopus -b:a 64k -bitexact` |

Apple formats, generated on 2026-12-25 with FFmpeg, 0.3 s, mono, same license:

| File | Command |
|---|---|
| `alac.m4a` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=0.3" -c:a alac -bitexact alac.m4a` |
| `tone.aiff` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=22050:duration=0.3" -c:a pcm_s16be -bitexact tone.aiff` |
