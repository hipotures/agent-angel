# agent-angel

Agent Angel nadzoruje lokalne obliczenia naukowe na Linuksie. `a2` to CLI,
`angeld` to ta sama binarka uruchomiona jako usługa użytkownika, a `angel-hub`
koordynuje węzły i wybudzenia. Agent i obliczenia działają na tej samej VM.

## Podgląd

Hub udostępnia panel pod ścieżką `/` na tym samym porcie co API.
Domyślny adres w HomeStack to `http://angel.homestack.app:8080/`.
Laravel Rust 0.2 uruchamia aplikację i obsługuje `/healthz`. Axum obsługuje
panel, API i WebSocket. Binarka zawiera The Mechanics 0.1.12 i fonty IBM Plex.

Panel odświeża węzły, zadania i wybudzenia co 5 sekund. Status APPROVED oznacza
zatwierdzenie węzła. Pole „Last seen” pokazuje ostatni kontakt.
W sekcji Nodes można zatwierdzić pojedynczy węzeł PENDING po sprawdzeniu jego ID.
Dashboard służy wyłącznie do podglądu.
Wykres z 24 godzin i liczniki zadań obejmują maksymalnie 1000 ostatnich zadań.
W razie błędu panel zachowuje ostatni odczyt i oznacza dane jako nieaktualne.

## Sesje i kroki

```sh
a2 submit --session f3-search --name baseline --session-dir trial --memo memo.md --profile cpu-strict --no-wake -- ./runner
a2 session list
a2 session show f3-search
a2 status baseline
a2 history --session f3-search
# Po zakończeniu całego badania
a2 session close f3-search
```

Nazwa sesji jest unikalna i rozróżnia wielkość liter. Dopuszczalne jest od 1 do 80
znaków ASCII z zestawu liter, cyfr, `-` oraz `_`. Pierwszy krok tworzy sesję
na danym węźle. Kolejne mogą używać innych katalogów na tym samym węźle.
W sesji może działać jeden krok jednocześnie. Zamknięcie wymaga zakończenia
aktywnego kroku i blokuje kolejne uruchomienia. Zgłoszenie z `--session`
wymaga dostępnego Huba. Bez tej opcji obowiązuje dotychczasowe powiązanie
katalogu przez `.a2/session_id`. Bez `--name` Hub nadaje numer, np. `#2`.

Polecenia przyjmują nazwę lub unikalny początek UUID. W razie konfliktu wybierz
dłuższy prefiks. Dla nazw zaczynających się od # używaj cudzysłowów w powłoce.
W CLI czas jest w UTC. Opcja `--json` zachowuje pełne ID i znaczniki Unix.

Pierwsza linia memo.md ma zawierać jednozdaniowy cel kroku do 256 znaków.
Daemon pomija puste linie, usuwa początkowe `# ` i skraca tytuł do 256 znaków.
Hub zapisuje tytuł, ścieżkę i SHA-256 pliku. Treść pozostaje na węźle.

Pole **Command** w Details pokazuje program i argumenty wybranego kroku.
Przy wznowieniu uwzględnia `resume_cmd`, jeśli je podano. Przycisk **Copy**
kopiuje polecenie z cytowaniem dla powłoki POSIX. Polecenie nie zawiera
zmiennych środowiska ani konfiguracji piaskownicy. Argumenty są dostępne
dla klientów API Huba, więc nie przekazuj w nich sekretów.

Przyciski **Preview memo** i **Download memo** w Details pobierają bieżący
plik z zatwierdzonego węzła przez WebSocket. Jeśli SHA-256 różni się od
zapisanego przy uruchomieniu, dashboard pokazuje ostrzeżenie przed pobraniem.
Hub przetwarza treść w pamięci, poza SQLite i kolejką zdarzeń.

Domyślnie odczyt jest wyłączony. Każdy klient z dostępem do API Huba może
pobrać udostępnione memo. Włącz tę funkcję tylko w zaufanej sieci.
Po aktualizacji Huba i węzła dodaj do `~/.config/agent-angel/node.toml`
przed sekcjami profili listę bezwzględnych ścieżek do dozwolonych projektów
lub katalogów roboczych, a następnie uruchom ponownie usługę `angeld`.

```toml
memo_roots = ["/work/projects"]
```

Węzeł ustala ścieżkę z lokalnego rekordu uruchomienia. Katalog sesji musi
należeć do jednego z powyższych katalogów, a plik do katalogu sesji.
Wymagany jest Linux z `openat2` i `/proc/self/fd`. Odczyt obejmuje wyłącznie
zwykłe pliki UTF-8 do 1 MiB. Węzeł odrzuca dowiązania symboliczne,
pliki z wieloma dowiązaniami twardymi i przejścia przez kolejne punkty
montowania wewnątrz dozwolonego katalogu.

Migracja zachowuje historyczne ID i numeruje kroki w kolejności utworzenia.
Nazwy starszych sesji są normalizowane, powtórzenia dostają przyrostek
`-2`, `-3` itd. Brakujących tytułów i skrótów nie da się odtworzyć z bazy.
Przed aktualizacją wykonaj kopię SQLite. Aktualizuj najpierw Hub, następnie
angeld i CLI razem, gdy węzeł nie wykonuje obliczeń.

Runner dostaje `A2_SESSION` z nazwą sesji oraz `A2_RUN_ID`. Producent telemetrii
może użyć tej nazwy jako `session.id` w Machina Visualis. Sam nadaje
`experiment_id` zgodnie z protokołem telemetrii. Powiązanie nie wymaga
wspólnej bazy, bibliotek ani wywołań między serwisami.
Opcjonalne `A2_DASHBOARD_URL`, np. `https://charts.example/s/{session}`,
dodaje na osi czasu odnośnik do zewnętrznej strony. Strona docelowa musi
obsługiwać wybrany format adresu. Hub nie pobiera wykresów.

## Zadania testowe

Po aktualizacji Huba, CLI i usługi angeld można oznaczyć zadanie flagą `--test`.

```sh
mkdir -p ~/angel-test
printf '%s\n' 'Dashboard test' > ~/angel-test/memo.md
a2 submit --test --session-dir ~/angel-test --memo memo.md --profile cpu-strict --no-wake -- /usr/bin/sleep 120
```

W Settings zaznacz **Show test runs**, aby uwzględnić testy w statystykach,
na listach Runs i Wakes oraz na wykresie. Domyślnie panel je ukrywa.
Przeglądarka zapamiętuje ten wybór oraz ustawienie Time zone (domyślnie UTC).
Flaga nie zmienia wykonania ani wybudzeń. Wznowienie dziedziczy oznaczenie.
Starsze wpisy bez `is_test` są traktowane jak zwykłe zadania.
CLI i API domyślnie zwracają obie grupy. Parametr `include_tests=false`
na listach `/api/v1/runs` i `/api/v1/wakes` filtruje wyniki przed limitem.

## Uruchomienie

Zbuduj workspace i przykładowego [runnera](crates/angel-node/examples/runner.rs).

```sh
cargo build --workspace --release --locked
cargo build -p angel-node --example runner --release --locked
```

Lokalny Hub do testów w jednym terminalu można uruchomić bez kont AI.

```sh
mkdir -p "$HOME/.local/state/agent-angel"
A2_DB="$HOME/.local/state/agent-angel/angel.db" \
A2_BIND=127.0.0.1:8080 A2_AUTO_APPROVE_CIDRS=127.0.0.1/32 \
target/release/angel-hub
```

Na VM wymagane są systemd użytkownika, cgroups v2 z delegacją CPU,
pamięci i PID, Bubblewrap oraz dostępne przestrzenie nazw użytkownika.
Instalator zapisuje pliki w katalogu domowym i włącza `angeld.service`.
Dla działającej instalacji po zmianie konfiguracji lub binarki zaplanuj
`systemctl --user restart angeld` po zakończeniu bieżących zadań.

```sh
target/release/a2 install --hub-url http://127.0.0.1:8080 --yes
export PATH="$HOME/.local/bin:$PATH"
a2 doctor --verify-sandbox
a2 node list
mkdir -p trial
cp target/release/examples/runner trial/
printf '%s\n' 'Sprawdź ukończenie 60 eksperymentów.' > trial/memo.md
a2 submit --session-dir trial --memo memo.md --profile cpu-strict --no-wake -- ./runner
a2 status --all
```

W trybie z agentem ustaw `A2_ACCOUNT` na ID profilu z agent-accounts
i opcjonalnie `A2_AGENT` na `codex`, `claude`, `gemini` lub `antigravity`.
Wybierz `--reset-session` zamiast `--no-wake`. Agent kończy turę po przyjęciu
zlecenia. Procedury zawiera [skill a2](skills/a2/SKILL.md), instalowany
w `~/.local/share/agent-angel/SKILL.md`. Wskaż ten plik w konfiguracji agenta.

## Wdrożenie i limity

[Manifest HomeStack](.homestack/services/angel/) używa schema 3 i lokalnego
wolumenu 5G. Obraz można zbudować przez
`podman build -t localhost/angel-hub:dev .`. Domyślnie serwer słucha na
porcie 8080. Zapewnij UID 10001 prawo zapisu do /data. Baza SQLite używa
WAL. Przed aktualizacją wykonaj kopię przez SQLite online backup lub po
zatrzymaniu Huba. Healthcheck to `GET /healthz`.

### Publikacja obrazu

[GitHub Actions](https://github.com/hipotures/agent-angel/actions/workflows/hub.yml)
buduje obraz Linux amd64 po zmianach kodu na `main` oraz na żądanie.
Po sprawdzeniu `/healthz` publikuje w GHCR tag `latest` i wersję
`<wersja Cargo>-<numer uruchomienia>`. HomeStack wybiera wersje numeryczne.

Przy pierwszej publikacji sprawdź [widoczność pakietu](https://github.com/users/hipotures/packages/container/agent-angel-hub/settings).
HomeStack wymaga anonimowego odczytu. Widoczność repozytorium i pakietu są
ustawiane osobno. Zmiana pakietu na Public jest nieodwracalna. Sprawdź
anonimowy odczyt na maszynie bez poświadczeń do GHCR.

```sh
podman pull ghcr.io/hipotures/agent-angel-hub:latest
```

### Konfiguracja

- `A2_QUOTA_URL` jest szablonem URL z polem `{id}`, np.
  `http://agent-accounts:8080/api/v1/profiles/{id}/limits`. Hub odczytuje
  `snapshot.limits` dla okien 300 i 10080 minut. Alternatywne ścieżki JSON
  Pointer dla procentów pozostałego limitu ustawiają `A2_5H_POINTER`
  i `A2_WEEKLY_POINTER`. Oba okna wymagają co najmniej 10%. Brak źródła,
  błąd lub nieaktualny snapshot pozostawiają wybudzenie w kolejce.
- `A2_AUTO_APPROVE_CIDRS` to lista sieci oddzielonych przecinkami.
  Sprawdzany jest bezpośredni adres TCP. Nie dodawaj adresu proxy,
  jeśli pośredniczy ono w rejestracji wielu niezaufanych klientów.
- W HomeStack rozprowadź binarkę i [node.toml](crates/angel-node/src/node.toml)
  do `~/.config/agent-angel/node.toml` na każdej VM. Uruchom `a2 install -y`.
  Po refresh sprawdź linger i delegację kontrolerów przez doctor.
  Węzeł wymaga pierwszego zatwierdzenia. Offline zachowuje ostatnią decyzję
  dla danego adresu Huba. Połączenie wychodzące wymaga dostępu do HTTP i WS.
- Na desktopie wystarczy binarka i `A2_HUB_URL`. Użyj `a2 node list --pending`,
  `a2 node approve NAZWA`, `a2 status --all`, `a2 history --limit 20`,
  `a2 wakes` i `a2 commands`. Polecenia sterujące zwracają ID polecenia,
  a wynik wykonania na VM jest widoczny w `commands`.
- `a2 drain --account ID`, `--node NAZWA` lub `--global` zatrzymuje nowe
  wybudzenia. `a2 undrain ID` usuwa wybraną blokadę, `a2 undrain` wszystkie.

## Protokół runnera

Na granicy eksperymentu sprawdź najpierw `.a2/stop`, również podczas pauzy.
Zapisz atomowo `.a2/checkpoint.json`, usuń stop i zakończ kodem 75.
Przy `.a2/pause` zwolnij GPU, utwórz `.a2/paused` i sprawdzaj markery co 5 s.
Po usunięciu pauzy usuń potwierdzenie. `a2 stop ID --force -y` zatrzymuje
scope bez gwarancji zapisania checkpointu. `a2 continue ID --no-wake`
wznawia bez konsoli. Opcjonalne `--resume-cmd '["./runner","--resume"]'`
przekazuje się przy submit.

Odkomentuj `progress` w profilu, jeśli runner aktualizuje plik wskazany
przez `A2_HEARTBEAT`. Przy `kind="unix_socket"` podaj absolutny `host_path`
gniazda kolektora, udostępnianego jako `A2_PROGRESS_SOCKET`. Kolektor
potwierdza postęp aktualizacją `.a2/heartbeat`. Przy włączonej sieci
`kind="http"` i `url` pozwalają obserwować zmiany pola JSON `heartbeat`.
Samo `/health` mv-source informuje o dostępności telemetrii.

Progi alarmu i zatrzymania wynoszą 15% i 2% i-nodów oraz 20 i 2 GB.
Na wolumenach o pojemności do 20 GB progi miejsca wynoszą 15% i 2%.
Wybieraj osobne katalogi sesji bez sekretów. Cała ich zawartość jest
dostępna procesowi. Ograniczenia dotyczą obliczeń, a agent CLI ma
uprawnienia użytkownika. MemoryMax dotyczy RAM. VRAM jest monitorowany.

## Weryfikacja

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test -p angel-cli --locked --test local -- --ignored
cargo build --workspace --release --locked
```

## Kontrakt v1

Typy komunikatów definiuje [angel-core](crates/angel-core/src/protocol.rs).
Identyfikatory są UUID, czas zdarzeń jest w milisekundach od epoki Unix, a pola czasu w listach Huba w sekundach.
Operator i węzły korzystają z zaufanego LAN. Każdy klient z dostępem do API
może wykonywać operacje administracyjne i podawać cudzy UUID. Dostęp zewnętrzny
wymaga Pangolin i zablokowania bezpośredniego dostępu do portu Huba.

| Transport | Żądanie | Odpowiedź |
| --- | --- | --- |
| POST /api/v1/nodes/enroll | Enrollment | EnrollmentReply |
| POST /api/v1/events | Event | EventReceipt |
| GET /api/v1/ws | NodeFrame po upgrade | HubFrame |
| POST /api/v1/submissions | Event z Submitted | ID sesji i nazwy sesji oraz kroku |
| GET /api/v1/sessions | opcjonalne include_tests | Lista sesji |
| GET /api/v1/sessions/{name} | nazwa lub ID | Sesja, kroki, alarmy i wybudzenia |
| POST /api/v1/sessions/{name}/close | `{}` | Zamknięta sesja |
| GET /api/v1/memos/{id} | pełny UUID uruchomienia | bieżące memo (text, html, changed), bez cache |
| GET /api/v1/runs/{id} | nazwa lub ID | RunStatus, metadane memo i tablica argumentów `command` |

Węzeł zachowuje UUID w `~/.local/state/agent-angel/node_id`. Po połączeniu
wysyła `HELLO` i odbiera `STATUS`. Tylko zatwierdzony węzeł otrzymuje polecenia.
Potwierdzenie transportowe `RECEIVED` następuje po trwałym zapisie zdarzenia.
Ponowienie zachowuje identyfikator zdarzenia lub polecenia. Odbiorca musi
rozpoznać duplikat przed zmianą stanu. ACK agenta dotyczy konkretnego wake.

## Reguły węzła

- Agent i obliczenia są na tej samej VM. Operator może sterować zdalnie.
- Przed resetem i wybudzeniem sterownik sprawdza tożsamość procesu i koniec tury.
  Aktywne pisanie, trwająca tura i stan blocked wstrzymują wysyłkę.
  Przy braku obsługi detekcji wymagane jest 5 s ciszy panelu.
  Po 120 s pomijamy reset i raportujemy przyczynę. Wybudzenie wraca do kolejki.
- Brak zadeklarowanego heartbeat przez 120 s powoduje alarm i żądanie pauzy.
  Dopiero marker `.a2/paused` potwierdza pauzę. Przy izolacji sieci postęp
  pochodzi z pliku w katalogu sesji lub jawnie podmontowanego gniazda Unix.
- Wznowienie tworzy nowy run z zachowaniem oryginalnego argv i profilu.
  Opcjonalny resume_cmd to osobny wektor argumentów. Runner otrzymuje
  `A2_CONTINUE=1` i `A2_CHECKPOINT`. Flaga `--no-wake` wyłącza reset i wybudzenia,
  zachowując raportowanie.
- Daemon czyta stdout i stderr równolegle. Każdy strumień ma bieżący plik
  i jedną poprzednią generację, domyślnie po 16 MiB. Katalog logów jest
  osobny dla każdego uruchomienia i pozostaje poza zasięgiem procesu.
