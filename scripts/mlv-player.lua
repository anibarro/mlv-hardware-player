-- mpv and mpv.net: opens Magic Lantern .MLV clips through MLV Player, which
-- develops the raw video and hands it over on this computer.
-- MLV Player's installer fills in the path below.
local program = [[@PROGRAM@]]

mp.add_hook("on_load", 50, function()
    local path = mp.get_property("stream-open-filename", "")
    if not path:lower():find("%.mlv$") or path:find("^%a[%w+.-]+://") and not path:find("^file:///") then
        return
    end
    local r = mp.command_native({
        name = "subprocess",
        args = { program, "--serve", path },
        capture_stdout = true,
        capture_stderr = true,
        playback_only = false,
    })
    local address = r.stdout and r.stdout:match("http://%S+")
    if address then
        mp.set_property("stream-open-filename", address)
        mp.set_property("file-local-options/force-media-title", path:match("[^/\\]+$"))
    else
        mp.msg.error("MLV Player: " .. (r.stderr ~= "" and r.stderr or r.error_string or "could not start"))
    end
end)
