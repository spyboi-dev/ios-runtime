#!/bin/sh
# Regenerate the MP4 playback fixtures (requires ffmpeg).
# Output: tests/fixtures/mp4/{h264-aac.mp4,h264-pcm.mp4}
# 2 s, 320x240 H.264 baseline @30fps (testsrc2), 440 Hz sine audio.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p tests/fixtures/mp4
ffmpeg -y -loglevel error \
  -f lavfi -i "testsrc2=size=320x240:rate=30:duration=2" \
  -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" \
  -c:v libx264 -profile:v baseline -pix_fmt yuv420p -g 30 -bf 0 \
  -c:a aac -b:a 64k -ac 2 -shortest -movflags +faststart \
  tests/fixtures/mp4/h264-aac.mp4
ffmpeg -y -loglevel error \
  -f lavfi -i "testsrc2=size=320x240:rate=30:duration=2" \
  -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" \
  -c:v libx264 -profile:v baseline -pix_fmt yuv420p -g 30 -bf 0 \
  -c:a pcm_s16le -ac 2 -shortest -movflags +faststart \
  tests/fixtures/mp4/h264-pcm.mp4
