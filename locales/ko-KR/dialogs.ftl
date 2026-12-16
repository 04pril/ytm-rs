### Dialog titles, buttons and explanatory text.

dialog-clear-cache-title = 캐시를 삭제하시겠습니까?
dialog-cache-freed-size = 저장 공간을 { $size }만큼 확보합니다.
dialog-cache-frees-space = 저장 공간을 확보합니다.
dialog-delete-playlist-title = 재생목록을 삭제하시겠습니까?
dialog-delete-playlist = 재생목록 삭제
dialog-delete-upload-title = 업로드를 삭제하시겠습니까?
dialog-delete-upload = 업로드 삭제
dialog-name = 이름
dialog-my-playlist = 내 재생목록
dialog-search-playlists = 재생목록 검색
dialog-private-desc = 비공개 · 나만 볼 수 있습니다.
dialog-playlist-name = 재생목록 이름
dialog-description = 설명
dialog-optional-description = 설명 추가(선택 사항)
dialog-visibility = 공개 범위
dialog-private = 비공개
dialog-unlisted = 일부 공개
dialog-public = 공개
dialog-visibility-prompt = 변경하지 않음. 공개 범위를 바꾸려면 항목을 선택하세요.
dialog-turn-off = 끄기
dialog-stop-collaboration = 공동작업을 사용 중지하시겠습니까?
dialog-stop-collaboration-desc = 재생목록에서 공동작업자를 삭제합니다. 공동작업자가 추가한 곡은 그대로 남습니다.
dialog-collaboration-allow = 공동작업자는 노래를 추가할 수 있습니다.
dialog-collaboration-allow-private = 공동작업자가 곡을 추가할 수 있도록 이 비공개 재생목록을 일부 공개로 전환합니다.
dialog-new-collaborators = 새로운 공동작업자 허용
dialog-new-collaborators-desc = 끄면 초대 링크로 새로 참여할 수 없습니다.
dialog-copy-invite = 초대 링크 복사
dialog-invite-copied = 초대 링크를 복사했습니다. 링크를 연 사람은 누구나 곡을 추가할 수 있습니다.
dialog-invite-instructions = 초대할 사람에게 링크를 보내세요. 상대방은 YouTube Music에서 참여할 수 있습니다.
dialog-invites-off = 새 공동작업자는 참여할 수 없습니다. 초대 링크를 만들려면 ‘새 공동작업자 허용’을 켜세요.
dialog-collaborators = 공동작업자
dialog-no-collaborators = 아직 참여한 사람이 없습니다.
dialog-no-credits = YouTube Music에 이 항목의 크레딧이 없습니다. 크레딧은 곡에만 있으며 동영상에는 없습니다.
dialog-credits-failed = 크레딧을 불러올 수 없습니다.
dialog-delete-playlist-body = YouTube Music 보관함에서 “{ $title }”을(를) 삭제합니다. 이 작업은 되돌릴 수 없습니다.
dialog-delete-upload-body = YouTube Music에 업로드한 “{ $title }”을(를) 삭제합니다. 이 작업은 되돌릴 수 없습니다.
dialog-download-count = 다운로드 ({ $count })
dialog-edit-playlist = 재생목록 수정
dialog-picture = 이미지
dialog-change-picture = 이미지 변경
dialog-remove-picture = 제거
dialog-download-body = 다운로드할 곡이 { $count }개 남았습니다. 현재 곡부터 백그라운드에서 다운로드합니다.
dialog-download-collection-body = “{ $title }”에서 다운로드할 곡이 { $count }개 남았습니다. 현재 곡부터 백그라운드에서 다운로드합니다.
dialog-add-duplicates-title = 이미 재생목록에 있음
dialog-add-duplicates-some = 일부 곡이 이미 “{ $title }”에 있습니다. 그래도 추가할까요?
dialog-add-duplicates-body =
    { $count ->
        [1] “{ $songs }”은(는) 이미 “{ $title }”에 있습니다. 그래도 추가할까요?
       *[other] { $more ->
            [0] “{ $title }”에 이미 있는 { $count }곡: { $songs }. 그래도 추가할까요?
           *[other] “{ $title }”에 이미 있는 { $count }곡: { $songs } 외 { $more }곡. 그래도 추가할까요?
        }
    }
dialog-add-anyway = 그래도 추가
dialog-skip-duplicates = 중복 건너뛰기
dialog-lyrics-title = 가사 검색
dialog-lyrics-field-title = 제목
dialog-lyrics-hint-title = 곡 제목
dialog-lyrics-field-artist = 아티스트
dialog-lyrics-hint-artist = 아티스트 이름
dialog-lyrics-field-album = 앨범
dialog-lyrics-hint-album = 선택 사항
dialog-lyrics-field-duration = 재생 시간
dialog-lyrics-hint-duration = 예: 3:45
dialog-lyrics-search = 검색
dialog-lyrics-import = 파일 가져오기…
dialog-lyrics-searching = 검색 중…
dialog-lyrics-no-results = 가사를 찾지 못했습니다. 제목이나 아티스트 이름을 바꿔 검색하거나 파일을 가져오세요.
dialog-lyrics-import-empty = 파일에 사용할 수 있는 가사가 없습니다.
dialog-lyrics-import-failed = 파일을 읽지 못했습니다: { $error }
dialog-lyrics-import-too-large = 파일이 너무 큽니다({ $limit } MB 초과).
dialog-lyrics-import-not-utf8 = UTF-8 또는 UTF-16 텍스트 파일이 아니어서 가사를 읽을 수 없습니다.
dialog-lyrics-search-failed = 가사 서비스에 연결하지 못했습니다. 연결을 확인한 뒤 다시 시도하세요.
dialog-lyrics-file-filter = 가사
lyrics-source-local-file = 로컬 파일
dialog-lyrics-lines = { $count }줄

dialog-export-playlist = 재생목록 내보내기
dialog-export-csv = CSV로 저장…
dialog-export-json = JSON으로 저장…
dialog-export-extension = 이 형식에 맞는 .{ $extension } 확장자를 사용하세요.
