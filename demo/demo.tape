# bbx demo (about 40 s). Rendered with VHS in a container; see render.sh.
Output terminal.mp4
Set Shell bash
Set FontSize 22
Set Width 1280
Set Height 640
Set Padding 28
Set Theme "Catppuccin Mocha"
Set TypingSpeed 35ms
Set WindowBar Colorful

Hide
Type "/vhs/setup.sh && exec su - user" Enter
Sleep 1.5s
Type "cd ~/fw/blinky && clear" Enter
Sleep 500ms
Show

# Scene: start recording
Type 'bbx start "STM32 flash fails"' Sleep 300ms Enter
Sleep 2.5s

# Scene: work as usual
Type "make flash" Sleep 200ms Enter
Sleep 2.2s
Type "st-info --probe" Sleep 200ms Enter
Sleep 1.2s
Type 'bbx note "swapped USB cable, ST-Link LED on"' Sleep 200ms Enter
Sleep 1.2s
Type "export GITHUB_TOKEN=ghp_4f9Kq2LmZx81TbVwR7cYpN3sHdE0uJa6GiOo" Sleep 200ms Enter
Sleep 800ms
Type "make flash" Sleep 200ms Enter
Sleep 2.5s

# Scene: one command
Type "exit" Sleep 200ms Enter
Sleep 1.2s
Type "bbx report last" Sleep 200ms Enter
Sleep 3s

# Scene: the report
Hide
Type "clear; glow -s dark -w 78 ~/.local/share/cli-blackbox/sessions/*/report.md | less -R" Enter
Sleep 1.5s
Show
Sleep 3.5s
Type "/What failed" Sleep 400ms Enter
Sleep 6s
Type "/REDACTED" Sleep 400ms Enter
Sleep 5.5s
