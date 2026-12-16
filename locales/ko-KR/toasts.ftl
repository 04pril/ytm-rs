### The short notices at the bottom of the window.

# After unliking several songs at once; Undo sits beside it.
likes-removed = 좋아요 { $count }개를 취소했습니다

# An AirPlay or Chromecast speaker picked as the output device wouldn't play; the music
# stays on this computer. { $reason } is one of the airplay- or cast- lines below,
# starting in lower case.
airplay-couldnt-play = { $name }에서 재생하지 못했습니다: { $reason }
airplay-unreachable = 연결할 수 없었습니다
airplay-busy = 다른 기기의 오디오를 재생 중입니다
airplay-needs-pairing = 아직 지원하지 않는 암호 또는 페어링이 필요합니다
airplay-pairing-refused = 페어링을 거부했습니다(Apple TV에서는 설정 › AirPlay 및 HomeKit › 접근 허용을 같은 네트워크의 모든 사람으로 두세요)
airplay-no-clock = 시간 동기화 신호를 받지 못했습니다(방화벽이 UDP 포트 319와 320을 차단하고 있을 수 있습니다)
airplay-clock-ports = 시간 동기화에 필요한 UDP 포트 319와 320을 다른 앱(AirPlay 앱이나 PTP 서비스)이 사용 중입니다
# "sysctl …" and "CAP_NET_BIND_SERVICE" are a command and a Linux name: keep them as they are.
airplay-clock-ports-linux = 시간 동기화에 필요한 UDP 포트 319와 320이 root 전용이거나 다른 앱에서 사용 중입니다. root 전용이면 "sudo sysctl net.ipv4.ip_unprivileged_port_start=319"로 허용하거나 앱에 CAP_NET_BIND_SERVICE 권한을 부여하세요
airplay-failed = 문제가 생겼습니다
# The AirPlay speaker playing hung up (turned off, or another device took it over).
airplay-lost = AirPlay 스피커와 연결이 끊겼습니다
# Why a Chromecast (Google Cast) speaker wouldn't play, as the airplay- lines above.
cast-refused = 재생을 시작하지 않습니다(스테레오 페어나 그룹에 속해 있다면 해당 그룹을 선택하세요)
cast-unreachable = 이 컴퓨터에 연결할 수 없습니다(방화벽이 차단하고 있을 수 있습니다)
# The Chromecast speaker playing hung up (turned off, or another device took it over).
cast-lost = Chromecast 스피커와 연결이 끊겼습니다

## Recognize song: the card by the player bar while it listens to what the computer
## plays, and with what Shazam heard.

# The card's window title. Experimental: it uses an unofficial Shazam service.
recognize-overline = 곡 인식 · 실험 기능
# The command: in the tray menu, the shortcuts, the palette, and on the search box.
recognize-song = 곡 인식
recognize-experimental = 실험 기능
recognize-waiting = 소리를 기다리는 중…
recognize-waiting-line = 다른 앱에서 곡을 재생하세요
recognize-listening = 듣는 중…
recognize-listening-line = 소리가 감지되었습니다. 계속 재생해 두세요
recognize-identifying = 확인하는 중…
recognize-identifying-line = Shazam에서 곡을 찾는 중
recognize-no-match = 일치 없음
recognize-no-match-line = Shazam에서 일치하는 곡을 찾지 못했습니다
recognize-failed = 인식하지 못했습니다
recognize-unsupported = 이 컴퓨터는 재생 중인 소리를 녹음할 수 없습니다
recognize-headset-output = 헤드셋 출력을 녹음할 수 없습니다. 출력 장치를 스피커로 바꾼 뒤 다시 시도하세요.
recognize-no-device = 녹음할 수 있는 오디오 출력 장치가 없습니다
recognize-nothing-playing = 재생 중인 것이 없습니다
recognize-device-changed = 소리 출력이 바뀌었습니다. 다시 시도하세요.
recognize-offline = Shazam에 연결하지 못했습니다. 연결을 확인하세요.
recognize-no-answer = Shazam이 응답하지 않았습니다. 잠시 후 다시 시도하세요.
recognize-rate-limited = Shazam 요청 한도에 도달했습니다. { $secs }초 후에 다시 시도하세요.
# Buttons on the card.
recognize-playing = 지금 재생 중
recognize-play = 재생
recognize-playlist = 재생목록에 추가
recognize-cancel = 취소
recognize-dismiss = 닫기
toast-lyrics-saved = 가사를 저장했습니다.
toast-lyrics-reset-failed = 가사를 초기화하지 못했습니다.
