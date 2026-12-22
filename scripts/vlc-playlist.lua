-- VLC: opens Magic Lantern .MLV clips through MLV Player, which develops the
-- raw video and hands it over on this computer.
-- MLV Player's installer fills in the paths below.
local program = [[@PROGRAM@]]
local folder = [[@FOLDER@]]

function probe()
    return vlc.access == "file" and vlc.path:lower():find("%.mlv$") ~= nil
end

-- On Windows, os.execute shows a command window for a moment. The add-on that
-- comes with MLV Player can start it without one.
local function quietly(clip)
    local start = package and package.loadlib and package.loadlib(folder .. "mlv_explorer.dll", "open_for_vlc")
    local f = start and io.open(folder .. "vlc-request.txt", "w")
    if not f then
        return false
    end
    f:write(clip)
    f:close()
    start()
    return true
end

function parse()
    -- Windows paths are only safe to pass on in their address form.
    local clip = "file:///" .. vlc.path:gsub("\\", "/"):gsub("^/+", "")
    clip = clip:gsub('[ "&|<>^]', function(c) return string.format("%%%02X", c:byte()) end)
    local reply = folder .. "vlc-reply.txt"
    os.remove(reply)
    if not quietly(clip) then
        if program:find("\\") then
            os.execute('start "" /wait "' .. program .. '" --write-to "' .. reply .. '" --serve "' .. clip .. '"')
        else
            clip = clip:gsub("'", "%%27")
            os.execute("'" .. program .. "' --write-to '" .. reply .. "' --serve '" .. clip .. "'")
        end
    end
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
