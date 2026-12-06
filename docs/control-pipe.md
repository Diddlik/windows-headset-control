# Control pipe

The tray listens on the named pipe `\\.\pipe\HeadsetTray.Control` for other programs on the
same PC, such as the OpenDeckN3 stream deck plugin. Remote clients are refused.

One request per connection: the client writes one JSON object followed by a newline, the
tray carries it out the way the panel would and answers with the state as one JSON line,
then closes the connection. The pipe has one instance, so a client that finds it busy
(`ERROR_PIPE_BUSY`) retries after a moment.

## Requests

| Request | Does |
| --- | --- |
| `{"command":"state"}` | Nothing; answers with the state |
| `{"command":"micMute"}` | Toggles the Windows microphone mute |
| `{"command":"micLevel","value":80}` | Sets the Windows microphone level, 0 to 100 |
| `{"command":"noise"}` | Steps noise control: off, ANC, ambient |
| `{"command":"noise","mode":"anc"}` | Sets `off`, `anc` or `ambient` |
| `{"command":"gameChat","delta":-2}` | Moves the balance; negative is toward game |
| `{"command":"sidetone","value":5}` | Sets mic monitoring |
| `{"command":"eq","delta":1}` | Steps through the EQ presets and wraps |
| `{"command":"eq","value":0}` | Selects an EQ preset by slot |

`micLevel`, `gameChat`, `sidetone` and `eq` take either `delta` or `value`; values are clamped to the
range the headset has.

## Reply

```json
{"ok":true,"error":null,"device":"BlackShark V3 Pro HID","connected":true,
 "battery":89,"charging":false,"micMuted":false,"micSwitchMuted":false,
 "micLevel":{"value":80,"max":100,"text":"80%"},"noise":"off",
 "gameChat":{"value":10,"max":20,"text":"Balanced"},
 "sidetone":{"value":15,"max":15,"text":"15"},
 "eq":{"slot":1,"name":"Game","presets":["Standard","Game","Movie","Music"]}}
```

A value the headset does not have or has not reported is `null`. `micMuted` is the Windows
mute, `micSwitchMuted` the headset's own switch. `micLevel` and `micMute` work
without the headset. A refused request has `"ok":false` and
the reason in `error`, for example `the headset is not connected`. A change is shown as
asked for right away; the next `state` shows what the headset confirmed.
