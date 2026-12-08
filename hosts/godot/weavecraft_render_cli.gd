# Runs WeaveCraftRemote from the command line, without a project, and plays what it renders:
#   godot --headless --script weavecraft_render_cli.gd -- --out DIR [--port 7700] [--seconds 2] [--markers 0.5,1.5]
# Prints one line per stream (its length) and exits 0, or the reason and exits 1.
# Licence: MIT OR Apache-2.0, like WeaveCraft.
extends SceneTree


func _initialize() -> void:
	var remote_script: GDScript = load(get_script().resource_path.get_base_dir().path_join("weavecraft_remote.gd"))
	var args := OS.get_cmdline_user_args()
	var opt := {"port": "7700", "seconds": "2", "out": "", "markers": ""}
	for i in range(0, args.size() - 1):
		var key: String = args[i].trim_prefix("--")
		if opt.has(key):
			opt[key] = args[i + 1]
	if opt["out"] == "":
		printerr("give --out, the server's write root")
		quit(1)
		return
	var weave = remote_script.new("127.0.0.1", int(opt["port"]))
	var streams: Array = []
	var wav: String = String(opt["out"]).path_join("godot_take.wav")
	if opt["markers"] != "":
		var marks: Array = []
		for m in String(opt["markers"]).split(","):
			marks.append(float(m))
		streams = weave.render_to_markers(marks, wav)
	else:
		var s = weave.render_to_length(float(opt["seconds"]), wav)
		if s != null:
			streams = [s]
	if streams.is_empty():
		printerr("WeaveCraft: " + weave.last_error)
		quit(1)
		return
	var described = weave.post("/tool/describe", {})
	if described is Dictionary and described.get("nodes", []).size() > 0:
		var first: Dictionary = described["nodes"][0]
		var params: Dictionary = first.get("params", {})
		if not params.is_empty():
			var key: String = params.keys()[0]
			print("set_param %d %s: %s" % [int(first.get("id")), key, weave.set_param(int(first.get("id")), key, float(params[key]))])
	var players: Array[AudioStreamPlayer] = []
	for s in streams:
		var player := AudioStreamPlayer.new()
		player.stream = s
		root.add_child(player)
		players.append(player)
	await process_frame  # the players join the tree on the next frame
	for player in players:
		player.play()
		print("stream %.3f s, %d Hz, playing %s" % [player.stream.get_length(), player.stream.mix_rate, player.playing])
	quit(0)
