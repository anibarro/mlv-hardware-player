-- VLC: opens Magic Lantern .MLV clips through MLV Player, which develops the
-- raw video and hands it over on this computer.
-- MLV Player's installer fills in the paths below.
local program = [[@PROGRAM@]]
local reply = [[@REPLY@]]

function probe()
    return vlc.access == "file" and vlc.path:lower():find("%.mlv$") ~= nil
end

function parse()
    -- Windows paths are only safe to pass on in their address form.
    local clip = "file:///" .. vlc.path:gsub("\\", "/"):gsub("^/+", "")
    clip = clip:gsub('[ "&|<>^]', function(c) return string.format("%%%02X", c:byte()) end)
    local command
    if program:find("\\") then
        command = 'start "" /wait "' .. program .. '" --write-to "' .. reply .. '" --serve "' .. clip .. '"'
    else
        command = "'" .. program .. "' --write-to '" .. reply .. "' --serve '" .. clip:gsub("'", "%%27") .. "'"
    end
    os.remove(reply)
    os.execute(command)
    local f = io.open(reply, "r")
    if not f then
        vlc.msg.err("MLV Player could not open this clip")
        return {}
    end
    local address = f:read("*l")
    f:close()
    os.remove(reply)
    local name = vlc.strings.decode_uri(vlc.path):match("[^/\\]+$")
    return { { path = address, name = name } }
end
