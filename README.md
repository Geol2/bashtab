# bashtab

Git Bash 전용 탭 터미널 (Windows).

Git for Windows에 들어 있는 **진짜 mintty 창**을 탭 안에 그대로 끼워 넣습니다.
터미널을 새로 구현하지 않기 때문에 글꼴·색·`~/.minttyrc` 설정이 평소 Git Bash와 똑같고,
exe 하나(약 800KB)에 런타임도 필요 없습니다.

## 특징

- 탭마다 실제 mintty + bash 프로세스 (Win32 `SetParent`로 임베드)
- **크롬 스타일 탭 바**: 제목표시줄 자리에 탭이 들어가고, 최소화·최대화·닫기 버튼을 직접 그림
  - 탭을 끌어서 순서 바꾸기
  - 빈 곳을 끌어 창 이동, 더블클릭으로 최대화, Win11 스냅 레이아웃(최대화 버튼에 마우스 올리기) 지원
- **홈 화면**: 처음 켜거나 `+`를 누르면 열리는 새 탭 화면
  - 셸 카드(Git Bash / WSL 배포판)를 눌러 그 탭에서 바로 시작
  - 즐겨찾는 폴더: 폴더를 끌어다 놓거나 "+ 폴더 추가"로 등록, 클릭하면 그 폴더에서 Git Bash, 우클릭하면 WSL로 열기 / 제거
  - **글꼴**: 설치된 고정폭 글꼴과 크기를 골라 터미널 글꼴로 사용 (기본 Consolas 11pt, 새 탭부터 적용)
    - "mintty 기본 설정 사용"을 고르면 `~/.minttyrc` 설정을 그대로 씀
  - **최근 폴더**: Git Bash 탭에서 `cd`로 이동한 폴더 4개를 최신 순으로 보여 줌. 클릭하면 그 폴더에서 Git Bash, 우클릭하면 WSL로 열기 / 열린 탭에서 이동 / 즐겨찾기에 추가 / 제거
  - **Git 저장소**: PC의 고정 드라이브에서 git 폴더를 자동으로 찾아 원격 저장소 소유자별로 묶어 보여 줌 (폴더 이름, 브랜치, 경로)
    - 클릭하면 그 폴더에서 Git Bash, 우클릭하면 WSL로 열기 / 열린 탭에서 이동 / 즐겨찾기에 추가
    - 결과를 저장해 두고 바로 보여 주며, 목록을 열 때(5분에 한 번) 뒤에서 다시 찾음. "다시 찾기"로 바로 새로 고칠 수도 있음
    - `node_modules`, `AppData`, 숨김 폴더(`.cargo` 등) 안쪽과 저장소 안의 하위 저장소는 찾지 않음. 드라이브에서 8단계 깊이까지 찾음
  - **열린 탭을 그 폴더로 이동**: 터미널 탭을 우클릭해 "이동: 폴더"를 고르면 그 탭의 셸에 `cd`를 입력해 줌 (WSL 탭은 `/mnt/d/...`로 바꿔서)
  - 단축키 안내
- **WSL 탭**: 홈 화면이나 `+` 옆 `▾` 메뉴에서 설치된 WSL 배포판(Ubuntu 등)을 골라 같은 창에서 열기
  - 탭 앞 점 색으로 구분: 주황 = Git Bash, 보라 = WSL
  - WSL이 오류로 시작에 실패하면 탭을 남겨 오류 메시지를 보여줌
  - 배포판 디스크(`ext4.vhdx`)의 소유자가 Administrators라서 `E_ACCESSDENIED`로 못 켜지는 경우(관리자 터미널에서 `wsl --import`/`--move` 했을 때)를 미리 감지해, UAC 확인 한 번으로 소유자를 현재 사용자로 바꿔 줌
- **SSH 접속**: 홈 화면의 "SSH 접속"이나 `▾` 메뉴에서 서버를 골라 새 탭으로 접속 (탭 앞 점 색: 청록)
  - 서버 목록은 `~/.ssh/config`에서 읽음 (`Include` 포함, `*` 같은 패턴은 제외). 접속은 Git for Windows의 `ssh`가 함
  - "+ 서버 추가": 이름·주소·사용자·포트·키 파일을 적으면 `~/.ssh/config` 끝에 덧붙임. 고치거나 지우는 것은 "설정 파일 열기"에서
  - 접속이 안 되거나 끊기면 탭을 남겨 두고, Enter로 다시 접속 / `q`로 닫기
  - 비밀번호는 저장하지 않음. 필요하면 ssh가 터미널에서 물어봄
- 가벼운 시작 스크립트: `/etc/profile` 대신 외부 프로세스를 띄우지 않는 [`fast-rc.sh`](fast-rc.sh) 사용
  - Git Bash와 같은 프롬프트(git 브랜치 표시 포함), git 자동완성(첫 Tab에 로드), `~/.bashrc` 유지
- **화면 나누기**: 한 탭을 최대 6개 터미널로 나눠 보기 (2 = 좌우, 3 = 왼쪽 + 오른쪽 위아래, 4 = 2×2, 5, 6 = 3×2)
  - 탭 바의 분할 버튼(명령 패널 버튼 왼쪽)이나 탭 우클릭 메뉴에서 "창 하나 추가 / 선택한 창 닫기", 또는 "화면 하나로 / 2개로 / 4개로"
  - Ctrl+Shift+D로 창 하나 추가
  - 탭을 끌어 터미널 화면 위에 놓으면, 원래 보던 탭에 그 탭이 분할 창으로 합쳐짐. 놓을 자리(창의 왼쪽/오른쪽 절반)가 주황색으로 표시됨
  - 창 사이 경계선을 드래그하면 크기 조절. "창 크기 똑같이"로 되돌리기
  - 새 창은 지금 창과 같은 셸, 같은 폴더(Git Bash)에서 시작. 선택된 창은 주황 테두리로 표시되고, 명령 패널·폴더 이동·다시 시작은 선택된 창에 적용
  - 창에서 `exit`하면 그 창만 닫히고 나머지가 자리를 채움
- **자주 쓰는 명령 패널**: 터미널 탭 오른쪽에 자주 쓰는 명령을 모아 두고 클릭하면 그 탭에서 바로 실행
  - 우클릭: 실행 / 입력만 하기(Enter 없이) / 목록 편집
  - "편집"을 누르면 메모장으로 `commands.txt`가 열리고, 저장하면 바로 반영. 한 줄에 하나씩 `[이름] 명령` 또는 `명령`
  - 탭 바의 명령 버튼(최소화 버튼 왼쪽)으로 패널 열기/닫기
- **환경변수 바로 반영**: 시스템 속성이나 `setx`로 환경변수를 바꾸면 bashtab을 다시 켜지 않아도 새로 여는 탭(창)부터 적용. 이미 열린 셸은 그대로라 새 탭을 열면 됨
- **PDF 만들기**: 홈 화면의 "PDF 만들기" 카드를 누르거나 이미지 파일을 창에 끌어다 놓고 "PDF 만들기"를 고르면 PDF 한 개로 묶음
  - JPG · PNG · GIF · BMP · TIFF · ICO에 더해 WebP · HEIC/HEIF · AVIF · JPEG XR · JPEG XL · DDS, 카메라 RAW(NEF · CR2 · CR3 · DNG · ARW 등)도 읽음 (WebP/HEIC/AVIF는 Windows의 이미지 확장 코덱 사용. 없으면 Microsoft Store에서 "WebP 이미지 확장", "HEIF 이미지 확장" 설치)
  - 확장자가 아니라 파일 앞부분 바이트로 형식을 판단해서, 확장자가 틀리거나 없어도 읽고, 이미지가 아닌 파일은 빼고 알려 줌. 움직이는 이미지(GIF · WebP)는 첫 장면만 넣음
  - 이미지 하나가 A4 한 쪽(가로 사진은 가로 방향)에 맞춰 들어가고, 파일 이름 순서(scan2 → scan10)로 정렬
  - JPG는 다시 압축하지 않고 원본 그대로 넣어 화질·용량이 그대로. 여러 쪽 TIFF는 쪽마다 한 장, 휴대폰 사진은 EXIF 방향대로 세움
  - Windows에 들어 있는 GDI+로 읽어서 따로 설치할 것 없음
- **TIFF 만들기**: 여러 이미지(낱장 TIFF, JPG 등)를 여러 쪽 TIFF 한 파일로 묶음. 파일 이름 순서, 여러 쪽 TIFF는 모든 쪽을 넣음
  - 흑백(1비트) 쪽은 1비트 그대로 CCITT G4로, 나머지는 LZW로 무손실 압축. 쪽마다 해상도(DPI)를 유지
- **JPG로 바꾸기**: 이미지를 고른 폴더에 JPG로 저장(품질 90). 여러 쪽 TIFF는 `이름_001.jpg`, `이름_002.jpg`처럼 쪽마다 한 장
  - 같은 이름이 있으면 덮어쓰지 않고 `이름 (2).jpg`로 저장. 이미 JPG인 파일은 빼고 알려 줌. 투명한 부분은 흰 배경으로
- 이미지 파일을 창에 끌어다 놓으면 PDF 만들기 / TIFF 만들기 / JPG로 바꾸기 중에서 고르는 메뉴가 뜸
- **상태 바**: 창 아래 얇은 줄에 CPU · 메모리 · 시스템 드라이브 사용량(막대 + 수치, 70%↑ 노랑 / 90%↑ 빨강)과 시계 표시. 1초마다 갱신, 옵션에서 끌 수 있음
- **옵션 창** (`▾` → 옵션…): 터미널 글꼴·크기 변경(미리보기 포함), 상태 바 켜기/끄기, 그리고 Git Bash에서 Windows 프로그램(java, node 등) 출력 인코딩을 UTF-8(코드페이지 65001) 또는 시스템 기본(CP949) 중에서 고름
  - Tomcat 로그처럼 UTF-8로 찍는 한글이 `硫붾돱`처럼 깨지면 UTF-8을 선택. 새로 여는 창부터 적용되고, 열린 창은 다시 시작하면 바뀜
- 다크 탭 바, 고해상도(DPI) 대응

## 단축키

| 키 | 동작 |
|---|---|
| `+` | 새 탭 (홈 화면) |
| Ctrl+Shift+T | 새 Git Bash 탭 |
| Ctrl+Shift+L | 새 WSL 탭 (기본 배포판) |
| Ctrl+Shift+D | 지금 탭에 창 하나 추가 (화면 나누기) |
| `▾` / `+` 우클릭 | 셸 선택 메뉴 (홈 / Git Bash / WSL 배포판 / SSH 서버) |
| Ctrl+Shift+W / 휠클릭 / × | 탭 닫기 |
| 명령 패널 클릭 / 우클릭 | 그 명령 실행 / 실행·입력만·편집 메뉴 |
| 홈 화면·Git 저장소 목록·명령 패널에서 휠 | 목록 스크롤 |
| 탭 끌기 | 탭 순서 바꾸기 |
| 탭 우클릭 | 최근·즐겨찾는 폴더로 이동 / 화면 나누기 / 다시 시작 / 강제 종료 / 탭 닫기 |
| Ctrl+Tab / Ctrl+Shift+Tab | 다음 / 이전 탭 |
| Alt+1~9 | N번째 탭 (9 = 마지막) |
| Ctrl+Shift+C / Ctrl+Shift+V | 복사 / 붙여넣기 (mintty) |

## 탭이 멈춘 것 같을 때

java, node, python 같은 Windows 프로그램을 앞쪽(foreground)에서 실행하면, 그 프로그램이 끝날 때까지 프롬프트가 돌아오지 않습니다.
mintty에서는 이런 프로그램의 출력이 보이지 않거나 Ctrl+C가 안 먹을 수도 있습니다.

- **탭 우클릭 → 강제 종료**: 그 탭에서 띄운 프로그램까지 모두 종료합니다 (탭마다 Windows 작업 개체로 묶어 관리).
- **탭 우클릭 → 다시 시작**: 모두 종료하고 같은 셸을 새로 엽니다.
- 서버나 에이전트처럼 계속 떠 있어야 하는 프로그램은 `winpty java ...`로 실행하거나, 서비스·백그라운드(`... > log.txt 2>&1 &`)로 돌리는 것을 권장합니다.

창을 닫으면 각 탭에 정상 종료를 요청합니다(bash가 남지 않음). 실행 중인 프로그램이 있어 mintty가 확인을 묻는 동안 한 번 더 닫으면 강제로 모두 종료합니다.

## 설치

[Git for Windows](https://gitforwindows.org/)가 설치되어 있어야 합니다 (설치 프로그램, `winget install Git.Git` 또는 `scoop install git`).
Git이 없는 PC에서 bashtab을 실행하면 winget으로 바로 설치할지 물어보고, 설치가 끝나면 이어서 열립니다. 휴대용 Git(PortableGit)을 쓰면 환경 변수 `BASHTAB_GIT_DIR`에 그 폴더를 지정하세요.

**Scoop (권장, SmartScreen 경고 없음)**

```powershell
scoop bucket add bashtab https://github.com/Geol2/bashtab
scoop install bashtab/bashtab
```

**직접 다운로드**

[Releases](https://github.com/Geol2/bashtab/releases)에서 `bashtab.exe`를 받아 실행하면 끝입니다.
아직 코드 서명이 없어서 처음 실행할 때 SmartScreen 경고가 뜨면 "추가 정보 → 실행"을 누르세요.

## 빌드

```bash
cargo build --release   # target/release/bashtab.exe
```

`v*` 태그를 push하면 GitHub Actions가 exe를 빌드해 Release에 올리고, Scoop manifest(`bucket/bashtab.json`)의 버전과 해시를 갱신합니다.

```bash
git tag v0.7.0 && git push origin v0.7.0
```

`BASHTAB_LOG=1` 환경 변수를 주고 실행하면 `%LOCALAPPDATA%\bashtab\debug.log`에 디버그 로그를 남깁니다.
즐겨찾는 폴더는 `%LOCALAPPDATA%\bashtab\favorites.txt`에 한 줄에 하나씩, 최근 폴더는 `recent.txt`에, 찾은 git 저장소 목록은 `repos.txt`에, 자주 쓰는 명령은 `commands.txt`에, 글꼴·패널 설정은 `settings.ini`(`font=`, `font_size=`, `commands_panel=`)에 저장됩니다.

## 아이콘

`icon.ico` / `icon.png`는 [`tools/make-icon.ps1`](tools/make-icon.ps1)로 생성합니다.

```powershell
./tools/make-icon.ps1 .
```

bashtab은 Git for Windows 프로젝트와 관련이 없습니다.

## 라이선스

[MIT](LICENSE)
