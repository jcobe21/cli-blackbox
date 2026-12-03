#!/bin/bash
# Build bbx-demo.mp4: intro card + terminal.mp4 with captions + outro card.
# captions.txt: "start end text" per line (seconds within terminal.mp4).
set -e
cd "$(dirname "$0")"
FONT=/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf
FONTR=/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf
BG=0x1e1e2e
mkdir -p cap
card() { # out duration line1 size1 line2 size2
  printf '%s' "$3" > cap/$1-1.txt; printf '%s' "$5" > cap/$1-2.txt
  ffmpeg -loglevel error -y -f lavfi -i color=c=$BG:s=1280x720:r=30:d=$2 \
    -vf "drawtext=fontfile=$FONT:textfile=cap/$1-1.txt:fontsize=$4:fontcolor=white:x=(w-tw)/2:y=(h/2)-th-10,\
drawtext=fontfile=$FONTR:textfile=cap/$1-2.txt:fontsize=$6:fontcolor=0xa6e3a1:x=(w-tw)/2:y=(h/2)+20,\
fade=t=in:st=0:d=0.4,fade=t=out:st=$(echo "$2-0.4" | bc):d=0.4" \
    -c:v libx264 -pix_fmt yuv420p $1.mp4
}
card intro 3 "You fixed it after 3 hours." 52 "Can you say how?" 44
card outro 4 "bbx: a flight recorder for your terminal" 40 "local-first · single static binary · Rust · github.com/jcobe21/cli-blackbox" 24

# Optional cut.txt: "start end" (seconds) per line, stretches of terminal.mp4
# to drop (e.g. a blank screen while a viewer starts). Captions are timed on
# the result.
cut=""
if [ -f cut.txt ]; then
  while read -r a b; do [ -n "$a" ] && cut="$cut+between(t,$a,$b)"; done < cut.txt
fi
src=terminal.mp4
if [ -n "$cut" ]; then
  ffmpeg -loglevel error -y -i terminal.mp4 -vf "select='not(${cut#+})',setpts=N/FRAME_RATE/TB" -an terminal-cut.mp4
  src=terminal-cut.mp4
fi

# Captions over the terminal recording.
f=""; i=0
while read -r s e text; do
  [ -z "$s" ] && continue
  i=$((i+1)); printf '%s' "$text" > cap/c$i.txt
  f="$f,drawtext=fontfile=$FONT:textfile=cap/c$i.txt:fontsize=30:fontcolor=0xcdd6f4:x=(w-tw)/2:y=640+(80-th)/2-6:enable='between(t,$s,$e)'"
done < captions.txt
ffmpeg -loglevel error -y -i "$src" -vf "fps=30,pad=1280:720:0:0:color=$BG,drawbox=x=0:y=640:w=1280:h=3:color=0xcba6f7@0.8:t=fill,format=yuv420p${f}" -c:v libx264 -pix_fmt yuv420p -an term-cap.mp4

printf "file 'intro.mp4'\nfile 'term-cap.mp4'\nfile 'outro.mp4'\n" > concat.txt
ffmpeg -loglevel error -y -f concat -safe 0 -i concat.txt -c:v libx264 -pix_fmt yuv420p -crf 20 -movflags +faststart bbx-demo.mp4
# Short GIF for the README: the terminal part only, smaller.
ffmpeg -loglevel error -y -i term-cap.mp4 -vf "fps=10,scale=880:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=96[p];[b][p]paletteuse=dither=bayer" bbx-demo.gif
ls -la bbx-demo.mp4 bbx-demo.gif
