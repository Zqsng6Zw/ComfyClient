; ComfyClient のインストーラフック
;
; アンインストール時の「アプリケーションデータを削除」を外すと
; %APPDATA%\<識別子> にジョブ DB とテンプレートが残る。
; その状態で再インストールしたとき、黙って以前のジョブが復活すると
; 驚かせるため、引き継ぐか消すかをここで選ばせる。
;
; 既定（サイレントインストール時を含む）は「引き継ぐ」。
; データを失う側を既定にしない。

!macro NSIS_HOOK_PREINSTALL
  ${If} ${FileExists} "$APPDATA\${BUNDLEID}\jobs.sqlite3"
    MessageBox MB_YESNO|MB_ICONQUESTION \
      "以前のジョブとテンプレートが残っています。$\n$\n\
はい：そのまま引き継ぎます$\n\
いいえ：削除して新規に始めます（元に戻せません）" \
      /SD IDYES \
      IDYES comfyclient_keep_appdata
    RMDir /r "$APPDATA\${BUNDLEID}"
    comfyclient_keep_appdata:
  ${EndIf}
!macroend
