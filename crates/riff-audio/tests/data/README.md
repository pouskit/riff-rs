# Test fixtures

1 kHz sine wave, 1 s, mono, 44.1 kHz, generated locally on 2026-11-02 using FFmpeg 9.0.2 (nothing downloaded). Synthetic signal with no copyright holder: CC0-1.0.

| File | Command |
|---|---|
| `tone.flac` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=1" -c:a flac tone.flac` |
| `tone.mp3` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=1" -c:a libmp3lame -b:a 64k tone.mp3` |
| `tone.ogg` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=1" -c:a libvorbis -q:a 1 tone.ogg` |
| `tone.m4a` | `ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=1" -c:a aac -b:a 64k tone.m4a` |

`tone_video.mp4`: non-fragmented two-track mp4 (static gray 64x64 H.264 video and 1 kHz stereo AAC audio), 6 s, 41,640 bytes, moov at start, interleaved tracks. Same origin and license as above.

`ffmpeg -f lavfi -i "color=c=gray:s=64x64:r=10" -f lavfi -i "sine=frequency=1000:sample_rate=44100" -t 6 -c:v libx264 -tune stillimage -preset veryslow -crf 40 -pix_fmt yuv420p -c:a aac -b:a 48k -ac 2 -movflags +faststart tone_video.mp4`

`hls/`: 3 s stereo 1 kHz sine wave in fMP4 AAC 32 kbit/s segments (`init.mp4`, `seg0..3.m4s`) and its `tone.m3u8` playlist, matching the structure of SoundCloud HLS streams. Same origin and license as above. EXTINF durations: 1.021678 / 0.998458 / 0.998458 / 0.023220 s.

`ffmpeg -f lavfi -i "sine=frequency=1000:sample_rate=44100:duration=3" -ac 2 -c:a aac -b:a 32k -f hls -hls_time 1 -hls_segment_type fmp4 -hls_fmp4_init_filename init.mp4 -hls_segment_filename "seg%d.m4s" -hls_playlist_type vod tone.m3u8`
