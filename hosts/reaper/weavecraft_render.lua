-- WeaveCraft host script for REAPER (ReaScript, Lua): renders the sound of a running
-- `weavecraft-cli serve` to the time selection's length, or to the project markers inside it
-- (one file per region), and inserts the files on the selected track at their places.
--
-- Start the server first, with the folder the sounds go to as its write root:
--   weavecraft-cli serve --automation-read-root DIR --automation-write-root OUT patch.weave
-- Then Actions > Show action list > New action > Load ReaScript, pick this file and run it.
-- It asks for the server address, the write folder and whether to split at markers, and
-- remembers them. It calls `curl` (part of Windows 10 and later, macOS and Linux).
--
-- Licence: MIT OR Apache-2.0, like WeaveCraft.

local SECTION = "WeaveCraft"
local MAX_SECONDS = 60.0

local function setting(key, default)
  local v = reaper.GetExtState(SECTION, key)
  if v == nil or v == "" then return default end
  return v
end

local function fail(msg)
  reaper.ShowMessageBox(msg, "WeaveCraft", 0)
end

local function json_number(x)
  return string.format("%.6f", x)
end

local function json_string(s)
  local escaped = s:gsub('\\', '\\\\'):gsub('"', '\\"')
  return '"' .. escaped .. '"'
end

-- POST `body` (a JSON text) to url .. path with curl; returns true or false and the answer.
local function post(url, path, body)
  local tmp = os.tmpname()
  local f = io.open(tmp, "w")
  if not f then return false, "cannot write a temporary file" end
  f:write(body)
  f:close()
  local cmd = string.format('curl -s -S -w "\\n%%{http_code}" -X POST -H "Content-Type: application/json" --data-binary @"%s" "%s%s"', tmp, url, path)
  local out = reaper.ExecProcess(cmd, 120000)
  os.remove(tmp)
  if not out then return false, "curl did not run" end
  -- ExecProcess gives "<exit code>\n<output>"
  local code, rest = out:match("^(%-?%d+)\n(.*)$")
  if code ~= "0" then return false, "WeaveCraft is not answering at " .. url .. " (" .. (rest or out) .. ")" end
  local answer, status = rest:match("^(.*)\n(%d+)%s*$")
  if status ~= "200" then return false, "WeaveCraft: " .. (answer or rest) end
  return true, answer
end

local function main()
  local ok, csv = reaper.GetUserInputs("WeaveCraft Sound", 3,
    "Server,Write folder (the server's write root),Split at markers (y/n),extrawidth=200",
    setting("url", "http://127.0.0.1:7700") .. "," .. setting("out", "") .. "," .. setting("markers", "n"))
  if not ok then return end
  local url, out, split = csv:match("^([^,]*),([^,]*),([^,]*)$")
  if not url or out == "" then return fail("Give the server and its write folder.") end
  url = url:gsub("/+$", "")
  reaper.SetExtState(SECTION, "url", url, true)
  reaper.SetExtState(SECTION, "out", out, true)
  reaper.SetExtState(SECTION, "markers", split, true)

  local start, stop = reaper.GetSet_LoopTimeRange(false, false, 0, 0, false)
  if stop - start < 0.001 then return fail("Make a time selection: the sound is rendered to its length.") end
  local length = stop - start
  if length > MAX_SECONDS then return fail(string.format("The selection is %.1f s; WeaveCraft renders up to %d s at a time.", length, MAX_SECONDS)) end

  local sep = package.config:sub(1, 1)
  local wav = out:gsub("[/\\]+$", "") .. sep .. "weavecraft_take.wav"
  local places = {}
  if split:lower():sub(1, 1) == "y" then
    local marks = {}
    local _, n_markers, n_regions = reaper.CountProjectMarkers(0)
    for i = 0, n_markers + n_regions - 1 do
      local _, isrgn, pos = reaper.EnumProjectMarkers(i)
      if not isrgn and pos > start + 1e-6 and pos < stop - 1e-6 then marks[#marks + 1] = pos - start end
    end
    table.sort(marks)
    marks[#marks + 1] = length
    local list = {}
    for i, m in ipairs(marks) do list[i] = json_number(m) end
    local okp, why = post(url, "/tool/render", '{"markers":[' .. table.concat(list, ",") .. '],"wav":' .. json_string(wav) .. '}')
    if not okp then return fail(why) end
    local stem = wav:gsub("%.wav$", "")
    local from = 0.0
    for i, m in ipairs(marks) do
      places[#places + 1] = { string.format("%s_%02d.wav", stem, i), start + from }
      from = m
    end
  else
    local okp, why = post(url, "/tool/render", '{"seconds":' .. json_number(length) .. ',"wav":' .. json_string(wav) .. '}')
    if not okp then return fail(why) end
    places[1] = { wav, start }
  end

  reaper.Undo_BeginBlock()
  if reaper.CountSelectedTracks(0) == 0 then
    reaper.InsertTrackAtIndex(reaper.CountTracks(0), true)
    reaper.SetOnlyTrackSelected(reaper.GetTrack(0, reaper.CountTracks(0) - 1))
  end
  local cursor = reaper.GetCursorPosition()
  for _, p in ipairs(places) do
    reaper.SetEditCurPos(p[2], false, false)
    reaper.InsertMedia(p[1], 0)
  end
  reaper.SetEditCurPos(cursor, false, false)
  reaper.Undo_EndBlock("Insert WeaveCraft sound", -1)
  reaper.UpdateArrange()
end

main()
