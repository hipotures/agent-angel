# Przegląd Agent Angel 0.2.43

Przegląd dotyczy [wersji a6cae3d](https://github.com/hipotures/agent-angel/tree/a6cae3dc60019157d5090789cf9770fd983dfadf). Numery wierszy odnoszą się do tej wersji, sprzed zmian instalatora. Ścieżki do plików Rust są względne wobec `crates/angel-<komponent>/src/`. Wnioski oznaczone jako odtworzone pochodzą z prób lokalnych, z tymczasowym katalogiem domowym, bazą SQLite i Hubem na interfejsie pętli zwrotnej.

**Najpilniejsze są cztery otwarte problemy P1.** Po przyjęciu zlecenia przez Hub można utracić jego lokalny zapis. Jedna trwale odrzucona wiadomość zatrzymuje synchronizację całego węzła. Potwierdzenie może dotyczyć innego powiadomienia z tego samego uruchomienia. Wznowienie może użyć danych z wcześniejszych obliczeń.

P1 oznacza ryzyko utraty kontroli nad pracą, utraty wyniku lub wykonania niewłaściwych obliczeń. P2 obejmuje błędne działanie, mylący stan i istotną degradację wydajności. P3 obejmuje utrzymanie i jakość diagnostyki.

## P1 · Otwarte

### 1. Hub może zablokować sesję zadaniem, którego węzeł nie zna

**Odtworzone.** Przy braku prawa zapisu do katalogu `runs` nazwana sesja dostała w Hubie krok `SUBMITTED`. CLI zwróciło błąd zapisu, lokalnie nie powstał żaden rekord. Kolejne zgłoszenie zostało odrzucone z powodu aktywnego kroku. Polecenie zatrzymania zakończyło się błędem braku pliku.

W [node/runtime.rs, w. 263–323](https://github.com/hipotures/agent-angel/blob/a6cae3d/crates/angel-node/src/runtime.rs#L263-L323) wysłanie i zatwierdzenie zgłoszenia poprzedza utworzenie katalogu i `run.json`. Blokadę kolejnego kroku zakłada `hub/sessions.rs` w wierszach 203–216. Ponowienie POST z tym samym identyfikatorem zabezpiecza przed zgubioną odpowiedzią tylko podczas życia procesu.

**Zalecenie.** Przed POST zapisać lokalnie zamiar zgłoszenia z trwałymi identyfikatorami uruchomienia i zdarzenia. Po restarcie ustalić wynik tej samej operacji w Hubie. Jeśli start jest niemożliwy, zakończyć rezerwację jawnym błędem. Samo sprawdzenie uprawnień przed POST nie pokrywa awarii po transakcji.

**Test akceptacyjny.** Przerwać węzeł przed POST, po zatwierdzeniu oraz po odebraniu odpowiedzi. Po odzyskaniu każda próba ma dokładnie jeden krok albo jednoznaczne odrzucenie. Żaden aktywny krok nie pozostaje bez właściciela.

### 2. Zdarzenie z zamkniętej sesji blokuje synchronizację całego węzła

**Odtworzone.** Po zamknięciu sesji wyłączyłem testowy Hub. Węzeł przyjął lokalnie zadanie w poprzednim katalogu bez `--session` i drugie, niezależne zadanie. Po powrocie Huba dwa kolejne wysłania pierwszego zdarzenia zwróciły HTTP 400. Wszystkie sześć wpisów pozostało w `spool.jsonl`. Hub widział wyłącznie poprzednie uruchomienie.

[Node pobiera zawsze pierwszy wpis](https://github.com/hipotures/agent-angel/blob/a6cae3d/crates/angel-node/src/runtime.rs#L1005-L1019). Błąd kończy pętlę obsługującą również WebSocket. Zgłoszenie offline dopuszcza `node/runtime.rs` w wierszach 299–305, zamkniętą sesję odrzuca `hub/sessions.rs` w wierszach 171–174. `hub/main.rs` w wierszach 33–39 zwraca 400 także dla błędów wewnętrznych.

**Zalecenie.** Nadać błędom stabilne kody i rozróżnić konflikty trwałe, błędy serwera i transportu. Trwały konflikt odizolować razem z zależnymi zdarzeniami tego uruchomienia i pokazać operatorowi. Zachować kolejność w obrębie jednego zadania, ponawiać z tym samym ID i obsługiwać polecenia niezależnie od wysyłki. Automatyczne pomijanie każdego HTTP 400 grozi utratą danych.

**Test akceptacyjny.** Po ponownym połączeniu drugie zadanie ma osiągnąć `DONE`. Pierwszy konflikt musi pozostać widoczny i możliwy do naprawy. Polecenia sterujące mają działać w trakcie ponowień.

### 3. `a2 ack RUN_ID` może potwierdzić niedostarczone powiadomienie

**Odtworzone z symulatorem Herdr.** Najpierw dostarczono `ALERT`. Następnie dla tego samego uruchomienia powstało `DONE`. Po korekcie konta i wymuszeniu próby dostawy konsola była zajęta. Dostarczono łącznie jeden komunikat. Potwierdzenie z pierwszego komunikatu oznaczyło `DONE` jako `ACKED`, a `ALERT` pozostało w `WAKING`.

[Node zapisuje jeden plik wake na uruchomienie przed wysyłką](https://github.com/hipotures/agent-angel/blob/a6cae3d/crates/angel-node/src/runtime.rs#L516-L533). Późniejsze potwierdzenie odczytuje jego bieżącą zawartość w wierszach 1064–1068. Zob. również `drivers/console.rs` w. 114–122 oraz `hub/queue.rs` w. 78–96.

**Zalecenie.** Przekazywać `wake_id` w treści polecenia ACK i w CLI. Oddzielić rozpoczęcie próby od skutecznej dostawy. Starszą składnię dopuścić przy jednym jednoznacznym adresacie. Ponowne ACK tego samego powiadomienia powinno być bezpieczne.

**Test akceptacyjny.** Dwa powiadomienia, odwrócona kolejność potwierdzeń, druga próba w toku i ponowne ACK. Każda operacja może zmienić wyłącznie wskazane powiadomienie.

### 4. Wznowienie może użyć starego checkpointu

**Odtworzone.** Przed startem w katalogu sesji znajdował się `.a2/checkpoint.json` z wartością `99`. Nowe obliczenie zakończyło się kodem 1 bez utworzenia własnego checkpointu. `continue --no-wake` utworzyło drugi krok z odwołaniem do starego pliku.

[Walidacja](https://github.com/hipotures/agent-angel/blob/a6cae3d/crates/angel-node/src/runtime.rs#L501-L514) sprawdza typ pliku i poprawność JSON. `node/lib.rs` w. 31–56 przekazuje wspólną ścieżkę. Brakuje powiązania z uruchomieniem, które wytworzyło dane.

**Zalecenie.** Przechowywać checkpoint z identyfikatorem właściciela lub niezmienną kopię przypisaną do uruchomienia. Przy nowym niezależnym starcie archiwizować poprzednią wersję. Dla wznowienia weryfikować pochodzenie względem `continued_from`. Zachować zgodność ze skryptami zapisującymi dowolny JSON.

**Test akceptacyjny.** Stary plik, brak nowego zapisu i ponowne użycie katalogu muszą dać czytelny błąd. Wznowienie po prawidłowym zapisie przez właściwego poprzednika ma się udać.

## P1 · Poprawione przy wdrażaniu aktualizacji

| Problem w a6cae3d | Skutek przed zmianą | Zmiana i weryfikacja |
|---|---|---|
| `node/runtime.rs` w. 456–465 i 694–705. Po błędzie monitora zwalniano miejsce w kolejce | Odebranie prawa zapisu podczas pauzy dało dwa starty w tej samej kolejce i zero zakończeń | Węzeł utrzymuje nadzór i ponawia zapis. Po przywróceniu zapisu pierwszy krok przeszedł przez `PAUSED` do `DONE`, dopiero wtedy ruszył drugi. Niepewny wynik oczekiwania na proces blokuje kolejkę i wymaga sprawdzenia dziennika. |
| `node/runtime.rs` w. 941–950 i 1120–1123. Stan końcowy zapisano przed zdarzeniem, a przy starcie pomijano zakończone rekordy | Przy błędzie dopisania zdarzenia lokalnie było `DONE`, w Hubie po restarcie nadal `RUNNING`. Inne zadania synchronizowały się normalnie | Rekord zawiera niewysłaną zmianę stanu z ID i czasem. Po przerwaniu procesu między zapisami następny demon odtworzył zdarzenie. Hub zgłosił `DONE`. Powtórki wykorzystują istniejącą deduplikację w `hub/queue.rs` w. 23–38. |

Te poprawki pokrywają zapis przejść stanu i błędy obserwatora. Pozostają osobne problemy pierwszej rejestracji, trwałych konfliktów oraz awarii przed uzyskaniem kodu wyjścia dziecka. Dopisanie zdarzenia do kolejki lokalnej nie oznacza jeszcze odbioru przez Hub.

## P2 · Pozostałe problemy funkcjonalne

Poniższe przypadki odtworzono, chyba że podano analizę statyczną. Każdy wiersz wskazuje także oczekiwany kierunek poprawki.

| Obszar i miejsce | Wynik próby | Zalecenie |
|---|---|---|
| Anulowanie dostawy. `hub/queue.rs` 143–151, 261–289 i `drivers/console.rs` 447–559 | `dismiss` przy zajętej konsoli zmienił stan na `ACKED`. Gdy konsola się zwolniła, węzeł wysłał zaległą wiadomość | Przekazać anulowanie aktywnej próbie. Przed wysłaniem potwierdzić, że próba jest nadal ważna. Poinformować o próbie, której nie można już odwołać. |
| Błędy powiadomień. `hub/queue.rs` 98–109, 217–218 | Po błędzie braku panelu Herdr i przyspieszeniu wygaśnięcia próby w testowej bazie diagnostykę zastąpił `ACK_TIMEOUT` | Powiązać wynik z konkretnym `command_id`. Zachować błąd dostawy i odróżnić go od braku ACK po udanej dostawie. |
| Aliasy kont. `hub/schema.sql` 39, `hub/queue.rs` 221–230, 266 i `drivers/quota.rs` 162–190, 276–302 | Dwa identyfikatory tego samego profilu w testowym API limitów dały równocześnie dwa wpisy `WAKING` | Używać klucza złożonego z dostawcy i rozpoznanego ID profilu do blokad i wstrzymywania dostaw. Zachować pierwotny alias do prezentacji. |
| `continue --no-wake`. `node/lib.rs` 31–37 i `node/runtime.rs` 248–251 | Po zniknięciu dawnego panelu i przy poprawnym checkpoincie dla `STOPPED` wystąpił błąd `Herdr pane label not found` | Wyczyścić odziedziczoną konsolę przy `no_wake` i pominąć jej ponowne wiązanie. |
| `stop --force`. `node/runtime.rs` 497–500, 918–926 i `hub/main.rs` 516–517 | Symulowane `systemctl stop` zwróciło błąd. Następnie proces zakończył się kodem 0, ale wynik to `FAILED / OPERATOR_STOP` | Rozdzielić żądanie, skuteczne zatrzymanie i wynik procesu. Po błędzie wycofać znacznik oraz skorygować flagę żądania w Hubie. |
| Odzyskanie procesu. `node/runtime.rs` 682–686, 710–714 i 1131–1145 | Po restarcie z nadal istniejącym zakresem systemd normalne zakończenie symulowanego procesu dało `PROCESS_CRASH` bez kodu wyjścia | Niezależny proces nadzorujący powinien utrwalać kod wyjścia i obsługiwać strumienie, jeśli ma być wspierany restart w trakcie pracy. Obecny instalator czeka na zakończenie. |
| `a2 status`. `cli/main.rs` 846–858, `cli/human.rs` 560–610 i `hub/main.rs` 269–273, 360 | Przy 10 tys. rekordów najstarszy aktywny krok zniknął nawet z `--all --limit 0`. JSON zwrócił 1000 wpisów. `--wide --no-tests` pokazało test | Pobrać aktywne kroki i oczekujące powiadomienia niezależnie od limitu historii. Filtrować przed wyborem formatu. Dla pełnej listy stronicować po stabilnym kluczu. |
| `a2 logs`. `cli/main.rs` 443–448, 475–479, 574–589 i `node/logs.rs` 33–36 | Nowszy krok `QUEUED` wygrał z `RUNNING`, po czym pojawiło się `stdout.log not found`. Jawny identyfikator działał | Domyślnie wybierać ostatnie rozpoczęte wykonanie. Dodatkowo analiza statyczna wskazuje, że przy rotacji trzeba śledzić tożsamość pliku i rozmiar, aby nie pominąć początku szybko rosnącej nowej generacji. |
| `watch-probe`. `cli/main.rs` 374–404 i `node/runtime.rs` 236–238 | Dla limitu 1 s odpowiedź HTTP 200 po 1,71 s nadal oznaczała sukces. Po wyjściu 75 pozostał plik `.a2/stop` blokujący ponowne użycie katalogu | Stosować bezwzględny termin dla zapytania i uśpienia. Po obsłużeniu żądania usunąć znacznik zgodnie z kontraktem zadania. |
| Wybór Huba. `cli/main.rs` 625–631, 839–844 i `node/runtime.rs` 263–270 | Po skierowaniu wyłącznie CLI na niedostępny adres `submit --session` trafiło do innego, działającego Huba skonfigurowanego w demonie | Przed zgłoszeniem porównać docelowy Hub z adresem używanym przez węzeł. Pokazać rozbieżność bez ujawniania danych dostępowych. |
| Nawigacja. `hub/web/app.js` 94–107 i 581 | W Chromium po przejściu z `trial4` do `trial3` w tej samej sesji link w szczegółach otworzył `trial4`. Powrót także wskazał `trial4`. Link w wierszu działał | Odświeżyć procedurę kliknięcia po zmianie identyfikatora kroku. Porównanie samej nazwy sesji pozostawia starszy rekord w domknięciu. |
| Alarmy. `node/runtime.rs` 818–839 i `drivers/health.rs` 87–98, 253–275 | Analiza statyczna. Stan poprawny usuwa kod `DISK`, pozostawiając `LOW_DISK` lub `LOW_INODES`. Dane GPU dotyczą wszystkich urządzeń | Kasować zestaw alarmów właściwy dla danej sondy. Przetestować sekwencję ostrzeżenie, powrót do normy, ostrzeżenie. Oddzielić wykorzystanie GPU węzła od wykorzystania przez zadanie. |

## Wydajność

### P2 · Odczyty historii blokują inne żądania

Pomiary dotyczą lokalnej kompilacji `--release`, tymczasowej bazy SQLite na tmpfs, jednego węzła i 10 kroków na sesję. Wszystkie kroki mieszczą się w 24 godzinach, najstarszy jest aktywny, a jeden ma tag testowy. Wyniki to mediany z pięciu żądań po rozgrzewce, od rozpoczęcia żądania HTTP przez klienta Python do odczytu JSON. Dla stronicowania rozmiar strony wynosił 10, a testy były wyłączone. Tabela pokazuje skalowanie na jednym hoście. Nie określa przepustowości produkcyjnej.

| Zapytanie w `/api/v1` | 1 000 kroków | 10 000 kroków |
|---|---:|---:|
| `nodes` | 0,31 ms | 0,28 ms |
| `dashboard-summary` | 0,87 ms | 7,80 ms |
| `page/runs?order=recent` | 5,28 ms | 48,33 ms |
| `page/runs` | 7,09 ms | 83,61 ms |
| `page/runs?search=notfound` | 15,97 ms | 180,07 ms |
| `page/sessions` | 3,02 ms | 30,62 ms |
| `runs?limit=20` | 0,57 ms | 0,63 ms |

Przy 10 tys. kroków uruchomiłem dodatkowo pojedynczy test współbieżny. Zapytanie `nodes` wysłane 25 ms po rozpoczęciu wyszukiwania trwało **153,42 ms**. Samo wyszukiwanie trwało 178,49 ms. Zwykła mediana dla `nodes` wynosiła 0,28 ms.

W `hub/main.rs` w. 61–63 pula ma jedno połączenie. W ogólnej ścieżce `hub/pagination.rs` w. 30–38 i 114–145 SQL buduje rozbudowane obiekty JSON, numeruje rekordy i filtruje przed wybraniem strony. Szybsza ścieżka `order=recent` nadal liczy i sortuje rekordy. `hub/sessions.rs` w. 133–135 wyszukuje prefiksy przez funkcję na kolumnie.

**Kolejność optymalizacji**

1. Wybrać klucze i kolejność strony na wąskim zestawie kolumn. Kosztowne złączenia, odczyt ostatnich poleceń, powiadomienia i JSON wykonywać dla wybranych kluczy. Oddzielić liczniki i dostępne filtry. Zachować priorytet aktywnych kroków i kolejność FIFO.
2. Porównać plany `EXPLAIN QUERY PLAN` dla zwykłej strony, braku trafień i głębokiej strony. Dobierać indeksy pod zaobserwowane skany. Rozważyć kursor z jednoznacznym kluczem dla kolejnych stron.
3. Przy aktywnym WAL sprawdzić małą pulę czytelników przy zachowaniu serializacji zapisów. Zmierzyć opóźnienie obsługi zdarzeń i komend podczas obciążenia panelem, w tym percentyle 95 i 99. Powtórzyć dla 100 tys. rekordów na dysku docelowym.

### P2 · Synchronizacja po długiej przerwie

W `node/runtime.rs` w. 1010–1017 dla pojedynczego potwierdzenia demon czyta cały plik dwukrotnie i przepisuje resztę pod blokadą. Przy 10 tys. wpisów po 500 B, bez nowych dopisań, suma rozmiarów odczytów wynosi około **50 GB**, a zapisów około **25 GB**, mimo że kolejka zaczyna od 5 MB. To oszacowanie pracy na danych, nie wynik pomiaru fizycznego transferu na dysku. Liczba przetwarzanych bajtów rośnie kwadratowo.

W pierwszej kolejności warto użyć trwałego kursora potwierdzeń i okresowej kompakcji albo tabeli zdarzeń z indeksem kolejności. Operacje blokujące przenieść poza wątki wykonawcze Tokio. Po awarii dopuszczać powtórzenie niepewnej partii z tymi samymi ID. Mierzyć czas opróżniania kolejki i reakcji na `stop` podczas synchronizacji. Utrwalanie przejść stanu w tej zmianie dodaje zapis małego rekordu przy usuwaniu znacznika oczekującej wysyłki. Koszt przepisywania całego pliku pozostaje otwarty.

### P2 · Limity kont, odświeżanie panelu i rozrost bazy

- `hub/queue.rs` w. 221–260 sprawdza konta kolejno. `drivers/quota.rs` pobiera profile i limity, a ścieżka listowania może uruchomić wiele zapytań jednocześnie. Warto współdzielić listę profili na czas cyklu i ograniczyć liczbę równoległych zapytań. Przed wysyłką ponownie sprawdzać stan konta, wstrzymania i ważność decyzji.
- `hub/web/app.js` w. 1444–1467 czeka w `Promise.all` na limity nawet przy wyświetlaniu uruchomień. Limit żądania wynosi 8 s. Po pierwszym błędzie `quotasLoaded` pozostaje fałszywe. Renderować dostępne dane wcześniej, a limity odświeżać osobno z odstępem po błędach.
- `node/runtime.rs` w. 1009 i `hub/queue.rs` w. 23–32, 112 zapisują sygnały obecności w historii. Cykl 30 s daje około 2880 wpisów na stale połączony węzeł na dobę. Wystarczy aktualizować czas ostatniego kontaktu lub ograniczyć retencję sygnałów po ustaleniu wymagań diagnostycznych. Zachować deduplikację zdarzeń biznesowych.

## Utrzymanie i wdrożenia

- **P2.** `.github/workflows/hub.yml` w. 3–13 i 30–54 obejmuje każdą zmianę pod `crates/**` na `main`. Nawet poprawka samego CLI lub testów może ponownie opublikować obraz pod tym samym numerem i `latest`. Przed publikacją są sprawdzane zasoby i start kontenera. Brakuje testów całego workspace. Zalecam osobny etap testów i publikację z wersjonowanego tagu zgodnego z wersją binarki.
- **P3.** `README.md` odsyła do brakującego `INSTALL.pl.md`. Opis liczników panelu mówi o 1000 ostatnich uruchomieniach. Funkcja `summary` w `hub/pagination.rs` agreguje cały wybrany zakres. Limit 1000 dotyczy domyślnego zapytania do listy uruchomień.
- **P3.** Na wersji wyjściowej `cargo fmt --all -- --check` zgłaszało dziewięć plików. Po zmianach pozostaje osiem plików z wcześniejszymi różnicami. Clippy zgłasza dwa wcześniejsze ostrzeżenia, w `hub/main.rs` w. 371 i `cli/human.rs` w. 617. Pierwsze dotyczy zagnieżdżonego warunku, drugie krotki dziewięciu pól. Przy porządkowaniu CLI warto zastąpić ją strukturą z nazwami kolumn.

## Aktualizacja węzła i granice gwarancji

W tej wersji uchwyt procesu i czytniki strumieni należą do działającego demona. Zabicie go w czasie obliczeń grozi utratą logów i kodu wyjścia. Dlatego `make install` na zajętym węźle planuje usługę użytkownika, która przekazuje kolejkę **między zadaniami**. [Instrukcja obsługi](../README.md#upgrade-a-busy-node) obejmuje sprawdzenie stanu i anulowanie oczekiwania.

- Po uzyskaniu blokady dyspozytora stare zadania kończą się pod nadzorem. Wstrzymany proces nadal zajmuje miejsce. Polecenia sterujące pozostają dostępne. Starty ze wszystkich kolejek czekają, a nowe zadania bez kolejki mogą wydłużyć oczekiwanie.
- Na czas podmiany demon blokuje przyjmowanie nowych operacji. Instalator sprawdza identyfikatory, numery kolejności, profile i stan zapisanych zadań. Rozłączenie w czasie oczekiwania zwalnia blokadę. Po restarcie nowa wersja odczytuje kolejkę z dysku.
- Przy pierwszym przejściu ze starszej wersji brakuje blokady przyjmowania zgłoszeń. Instalator czeka na opróżnienie całej kolejki i kilkukrotnie sprawdza stan. Należy wstrzymać nowe zgłoszenia i wznowienia na czas tej pierwszej aktualizacji. Przy zmianie adresu Huba wymagane jest również wysłanie zaległych zdarzeń do poprzedniego Huba. Problem P1 nr 2 może wówczas wydłużyć oczekiwanie do czasu naprawy konfliktu.
- Powrót do poprzednich plików obejmuje obsłużone błędy instalacji i odrzucenie restartu przez systemd. `Type=exec` potwierdza uruchomienie programu. Późniejszy błąd inicjalizacji, przerwanie instalatora podczas zamiany plików lub awaria zasilania wymagają odrębnej obsługi. Po zatrzymaniu menedżera usług podczas oczekiwania trzeba ponowić `make install`.

## Zakres weryfikacji

Przegląd objął pięć pakietów Rust, przepływ HTTP i WebSocket, trwałość danych, procesy i kolejki, integracje konsol, limity, sondy zasobów, migracje SQLite, panel, instalator, kontener i publikację. Warto zachować walidację przejść stanów, deduplikację po ID zdarzenia, blokadę pojedynczego demona i niezależne opróżnianie obu strumieni logów.

| Kontrola | Wynik |
|---|---|
| Kompilacja `--locked` w trybie deweloperskim i wydaniowym | Obie zakończone powodzeniem |
| Testy Rust po zmianach | 61 standardowych oraz 2 uruchomione osobno z `--ignored`, wszystkie przeszły |
| Test kolejki z tymczasowym Hubem i symulatorem systemd | Kolejność FIFO, pauza, anulowanie, odrzucenie zgłoszenia w czasie restartu, odtwarzanie zmiany stanu po błędzie zapisu |
| Starszy demon z a6cae3d | W teście zakończył oba kroki przed próbą restartu |
| `make install-local` | Rzeczywista odizolowana usługa tymczasowa systemd, osobny katalog domowy, zastępczy `systemctl` dla instalacji. Druga instalacja została odrzucona |
| Próby dodatkowe | Błąd planowania, błąd restartu, zmiana Huba podczas niedostępności serwera, zadania CPU i `watch` w rzeczywistych zakresach systemd |
| Panel i obraz wyjściowy | `node --check`, kontrola zasobów marki, test linków w Chromium, lokalna budowa Podman i odpowiedzi z `/healthz` oraz `/api/v1/nodes` |

W testach bazowych jedna próba konsoli zależała od odziedziczonego `CODEX_THREAD_ID`, a symulatory kolejki nie obsługiwały sondy `--help` i odpowiedzi `LoadState=not-found`. Testy zostały odizolowane od tych zależności.

Nie korzystano z rzeczywistych kont agentów ani GPU. Przypadki dostaw i limitów odtworzono z lokalnymi symulatorami. Brak testu zaniku zasilania i pomiarów pod obciążeniem produkcyjnym. Nie wykonywano aktualizacji działającej instalacji użytkownika.

### Powtarzalne kontrole w repozytorium

```sh
cargo build --locked --workspace
cargo build --locked --release --workspace
cargo test --locked --workspace --no-fail-fast
cargo test --locked --workspace --no-fail-fast -- --ignored
python3 crates/angel-hub/tests/queues.py
node --check crates/angel-hub/web/app.js
sh scripts/sync-brand.sh --check
cargo clippy --locked --workspace --all-targets
cargo fmt --all -- --check
```

Dwa testy oznaczone `ignored` wymagają Linuksa z systemd użytkownika, cgroups v2 i Bubblewrap. Ostatnie dwie kontrole pokazują pozostałe ostrzeżenia i różnice formatowania.
