# WeaveCraft host script for Godot 4.4 or later: talks to a running `weavecraft-cli serve`.
# Render a patch to a clip length or to marker regions and get the sounds back as
# AudioStreamWAV, ready for an AudioStreamPlayer; set parameters while it runs.
#
#   var weave := WeaveCraftRemote.new()          # http://127.0.0.1:7700 by default
#   var stream := weave.render_to_length(2.5, "/abs/write-root/hit.wav")
#   if stream: $Player.stream = stream; $Player.play()
#   else: push_error(weave.last_error)
#   weave.set_param(3, "freq", 440.0)
#
# The paths must lie inside the server's --automation-write-root. Calls block until the
# server answers (a render takes about as long as the sound, at most `timeout_ms`), so call
# them from an editor tool, a loading screen or a thread, not every frame.
#
# Licence: MIT OR Apache-2.0, like WeaveCraft.
class_name WeaveCraftRemote
extends RefCounted

var host := "127.0.0.1"
var port := 7700
var timeout_ms := 120000
## Why the last call failed ("" after a success).
var last_error := ""


func _init(p_host := "127.0.0.1", p_port := 7700) -> void:
	host = p_host
	port = p_port


## POSTs `body` (JSON) to `path`; the answer parsed, or null with `last_error` set.
func post(path: String, body: Dictionary) -> Variant:
	last_error = ""
	var deadline := Time.get_ticks_msec() + timeout_ms
	var http := HTTPClient.new()
	var err := http.connect_to_host(host, port)
	if err != OK:
		return _fail("cannot reach WeaveCraft at %s:%d (%s)" % [host, port, error_string(err)])
	while http.get_status() in [HTTPClient.STATUS_CONNECTING, HTTPClient.STATUS_RESOLVING]:
		http.poll()
		if Time.get_ticks_msec() > deadline:
			return _fail("WeaveCraft did not answer in time")
		OS.delay_msec(2)
	if http.get_status() != HTTPClient.STATUS_CONNECTED:
		return _fail("WeaveCraft is not answering at %s:%d; start `weavecraft-cli serve`" % [host, port])
	err = http.request(HTTPClient.METHOD_POST, path, ["Content-Type: application/json"], JSON.stringify(body))
	if err != OK:
		return _fail("the request failed (%s)" % error_string(err))
	while http.get_status() == HTTPClient.STATUS_REQUESTING:
		http.poll()
		if Time.get_ticks_msec() > deadline:
			return _fail("WeaveCraft did not answer in time")
		OS.delay_msec(2)
	if not http.get_status() in [HTTPClient.STATUS_BODY, HTTPClient.STATUS_CONNECTED]:
		return _fail("the connection to WeaveCraft dropped")
	var bytes := PackedByteArray()
	while http.get_status() == HTTPClient.STATUS_BODY:
		http.poll()
		var chunk := http.read_response_body_chunk()
		if chunk.is_empty():
			if Time.get_ticks_msec() > deadline:
				return _fail("WeaveCraft did not answer in time")
			OS.delay_msec(2)
		else:
			bytes.append_array(chunk)
	var code := http.get_response_code()
	var text := bytes.get_string_from_utf8()
	http.close()
	if code != 200:
		return _fail("WeaveCraft: %s" % text)
	var parsed = JSON.parse_string(text)
	return parsed if parsed != null else {"text": text}


## Renders `seconds` of the patch to `wav` and loads it; null on failure.
func render_to_length(seconds: float, wav: String) -> AudioStreamWAV:
	if post("/tool/render", {"seconds": seconds, "wav": wav}) == null:
		return null
	return _load(wav)


## Renders once to the last marker (seconds) and returns one stream per region: from 0 to
## the first marker, then between each pair. Empty on failure.
func render_to_markers(markers: Array, wav: String) -> Array[AudioStreamWAV]:
	var out: Array[AudioStreamWAV] = []
	if post("/tool/render", {"markers": markers, "wav": wav}) == null:
		return out
	var bounds := {}
	for m in markers:
		if float(m) > 0.000001:
			bounds[snappedf(float(m), 0.000001)] = true
	var stem := wav.get_basename()
	for i in bounds.size():
		var s := _load("%s_%02d.wav" % [stem, i + 1])
		if s == null:
			out.clear()
			return out
		out.append(s)
	return out


## Sets one parameter of node `id` (one undo step in WeaveCraft).
func set_param(id: int, key: String, value: float) -> bool:
	return post("/command", {"cmd": "set_param", "id": id, "key": key, "value": value}) != null


func _load(path: String) -> AudioStreamWAV:
	var s := AudioStreamWAV.load_from_file(path)
	if s == null:
		_fail("cannot read %s" % path)
	return s


func _fail(why: String) -> Variant:
	last_error = why
	return null
