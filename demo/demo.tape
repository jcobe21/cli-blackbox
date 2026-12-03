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
Type "cd ~/shop-api && clear" Enter
Sleep 500ms
Show

# Scene: start recording
Type 'bbx start "Tests fail after a reboot"' Sleep 300ms Enter
Sleep 2.5s

# Scene: work as usual
Type "npm test" Sleep 200ms Enter
Sleep 2.5s
Type 'bbx note "postgres container is down after the reboot"' Sleep 200ms Enter
Sleep 1.2s
Type "export DATABASE_URL=postgres://shop:Xk9mP2vQ7rT4@localhost:5432/shop" Sleep 200ms Enter
Sleep 800ms
Type "docker compose up -d db" Sleep 200ms Enter
Sleep 1.2s
Type "npm test" Sleep 200ms Enter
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
