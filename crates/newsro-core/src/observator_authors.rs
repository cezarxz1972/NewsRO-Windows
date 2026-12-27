//! The journalists of observatornews.ro and the numbers their pages end in
//! (`/autori/lucia-cujba-id175.html`).
//!
//! The site has no list of them: an address is only linked from the author's own stories, so before
//! this list a name could be searched only after one of those stories had been seen on this computer.
//! Read from the site's author pages on 27 December 2026. Somebody newer is still found the old way
//! ([`crate::resolver::observator_author_page`]).

use crate::search::terms;

/// Pages of the people the name fits, at most three (a surname alone may fit several).
pub fn pages(name: &str) -> Vec<String> {
    let wanted = terms(name);
    if wanted.is_empty() {
        return Vec::new();
    }
    let fits = |slug: &&str| wanted.iter().all(|word| slug.split('-').any(|part| part == word));
    SLUGS.split_whitespace().filter(fits).take(3).map(|slug| format!("https://observatornews.ro/autori/{slug}.html")).collect()
}

const SLUGS: &str = "
catalin-oprisan-id1 bogdan-chiritescu-id5 diana-juncu-id7 alexandra-andronie-id8 cristian-totestean-id11 veronica-micu-id12 cristian-ionescu-id13
paula-rusanu-id14 nadina-zisu-id16 adelina-maris-id17 cosmin-staniloiu-id18 alin-tarnovschi-id19 mihaela-calin-id20 dan-constantin-id22
oana-iancu-id23 andrada-popovici-id24 sonia-simionov-id25 cristi-popovici-id27 andreea-filip-id28 redactia-observator-id29 daniel-murarescu-id30
larisa-andreescu-id31 cosmin-stan-id32 carmina-pricopie-id33 francesca-simionescu-id34 cristi-ionita-id35 ionela-lucan-id36 madalina-iacob-id37
corina-matlinschi-id38 sabrina-preda-id39 bianca-iacob-id40 clara-mihociu-id41 andreea-petrescu-id42 diana-speretoiu-id43 cristina-oprea-id44
andre-rotaru-id45 antonia-gasparovici-id46 laurentiu-radulescu-id47 valentin-stan-id48 rosse-stan-id49 alex-prunean-id50 iulia-dumitrascu-id51
sorin-secli-id52 anastasia-neagu-id53 cezara-radu-id54 alexandra-popescu-id55 ema-schweninger-id56 greta-neagu-id57 raluca-mandoiu-id58
alexandra-marin-id59 andra-mitu-id60 andreea-ditcov-id61 simona-vasiac-id62 andreea-milea-id63 ana-constantin-id64 dan-rosu-id65
iulian-focsaneanu-id66 silviu-visan-id67 daniel-samoila-id68 valentin-pircalabu-id69 ana-maria-ghiarasim-id70 carmen-moise-id71 lorena-radulescu-id72
lucsandra-sandulescu-id73 daniel-lare-id74 maria-rohnean-id75 cornel-preda-id76 simona-moloiu-id77 georgiana-ion-id78 cristi-georgescu-id79
francesca-vladica-id80 raluca-badica-id81 andreea-topan-id82 mihai-leder-id83 georgiana-botez-id84 andrei-naita-id85 sorin-tantos-id86
denisa-morariutamas-id87 alexandru-antonescu-id89 alana-tanasescu-id90 alina-fanuica-id91 andreea-cazacu-id92 dragos-cuzuban-id93 greta-gavrila-id95
andela-bara-id96 lidia-bobes-id97 alexandra-bucuroiu-id98 bogdan-dinu-id99 laurentiu-banches-id100 nicu-tatu-id101 iulia-mihalache-id102
marius-alexoiu-id103 catalina-buzoianu-id104 ionela-nedea-id105 amalia-dascalu-id106 vali-popovici-id107 cornelia-crismaru-id108 lili-trifu-id109
alexandra-duminica-id110 raluca-butan-id111 ovidiu-stan-id112 catalin-mos-id113 george-papuc-id114 radu-dan-id115 ana-obretin-id116
daciana-cordos-id117 simona-capsuna-id119 larisa-bernaschi-id120 adrian-obreja-id121 alexandru-badea-id122 simona-simionescu-id124 evi-popa-id125
bogdan-ocnaru-id126 claudiu-loghin-id127 adrian-lupusor-id128 oana-matache-id129 andreea-anghel-id130 horatiu-mihai-id131 andra-dolana-id132
iulia-iancu-id133 paul-nanian-id134 diana-udrescu-id135 mariana-zaharia-id136 laura-nureldin-id137 rares-fogas-id138 theodora-massini-id139
madeline-neagoe-id140 catalina-patru-id141 iulia-pop-id142 monica-palade-id143 marin-alexa-id144 alexandru-caruceriu-id145 mihaela-uretu-id146
radu-spoeala-id147 georgiana-dulgheru-id148 oscar-stanciu-id149 irina-munteanu-id150 oana-maria-chiriac-id151 octavia-geamanu-id152
bogdan-alecsandru-id153 olivia-paunescu-id154 radu-maxim-id156 gabriel-hizo-id157 liviu-redeleanu-id158 valentin-butnaru-id159 madalina-chitac-id160
laura-oana-id161 alin-stan-id163 marius-pancu-id164 dorin-galdau-id165 ovidiu-cojocaru-id166 ioana-petcu-id167 amalia-chirita-id168
mihaela-donosa-id169 angela-bertea-id170 ana-maria-cretu-id171 ioana-matei-id172 alexandra-paraschiv-id173 ioana-scarlatescu-id174 lucia-cujba-id175
bogdan-ciuca-id177 adrian-bonciu-id178 oana-ormenisan-id179 cristina-filip-id180 cristina-dimulescu-id181 valentin-nastaila-id182
adrian-popovici-id183 alin-ghiciulescu-id184 antonia-rosu-id185 maria-dogaru-id186 alexandra-boboc-id187 florina-ilicea-id188 ana-grigore-id189
dan-pavel-id190 madalina-parvu-id191 mihai-caloiu-id192 marina-dinu-id193 iris-dutescu-id194 florentina-lazar-id195 cristina-cruceru-id196
cosmina-balint-id197 eduard-marin-id198 aura-trif-id199 ingrid-tirziu-id200 cristina-nita-id201 claudiu-craciunica-id203 georgiana-anton-id204
marius-girlasiu-id205 codrina-petcu-id206 alessandra-stoicescu-id207 andra-costea-id208 ana-maria-gheorghe-id209 bianca-podosu-id210
anaida-glujdea-id211 liana-nica-id212 antuanela-raileanu-id213 cristina-tanasa-id214 denisa-dicu-id215 nadina-campean-id217 iuliana-pepene-id218
diana-severin-id219 ana-maria-munteanu-id220 iancu-guda-id221 dalia-ionescu-id222 denisa-gheorghe-id223 marko-pavlovici-id224 diana-sontica-id225
oana-bogdan-id226 daniela-ciuca-id227 raimond-petrut-id228 alexia-bucur-id229 laura-ilioiu-id230 alex-munteanu-id231 denisa-vladislav-id232
georgiana-pocol-id233 daiana-muflic-id234 albert-mincu-id235 luca-badila-id236 anita-lasculescu-id237 alexandru-paunescu-id238 teodora-tompea-id239
daria-ionescu-id240 catalina-osman-id241 ruxandra-dumitrescu-id242 radu-badiu-id243 nicoleta-males-id244 mario-tohaneanu-id245 catalin-onofrei-id246
daniel-petcu-id247 anda-anghelache-id248 florin-caruceru-id249 daniela-lupu-id250 elena-gangut-id251 ana-zenovie-id252 lucian-florea-id253
gabriela-patrulescu-id255 baltoi-alexandra-id256 stefan-dragomir-id257 alexandru-stroescu-id258 petrescu-andra-id259 andrei-marge-id260
mihail-pautov-id261 laura-doroftei-id262 stefan-ionescu-id263 silvestru-dragos-ioan-id264 aurelian-ciocan-id266 monica-verestiuc-id267
ioana-todorel-id268 ionut-lepa-id269 marius-apostol-id271 mihai-iorga-id272 cristina-calin-id273 andreea-dumitru-id274 ramona-sirbu-id275
ingrid-tinu-id276 madalina-chitu-id277 andrei-jipa-id278 gabi-vlad-id279 eniko-szanto-id280 andrei-crizbasan-id281 raluca-grigoroiu-id282
cristina-petrescu-id283 camelia-ureche-id284 cristina-airabedian-id285 andreea-craciun-id286 simona-cirstoiu-id287 ruxandra-ionita-id289
ilinca-baican-id290 daniel-matei-id292
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_leads_to_the_pages_it_fits() {
        let page = |slug: &str| format!("https://observatornews.ro/autori/{slug}.html");
        assert_eq!(pages("Lucia Cujbă"), [page("lucia-cujba-id175")]);
        assert_eq!(pages("cujba lucia"), [page("lucia-cujba-id175")]);
        assert_eq!(pages("Ana-Maria Crețu"), [page("ana-maria-cretu-id171")]);
        assert_eq!(pages("popovici"), [page("andrada-popovici-id24"), page("cristi-popovici-id27"), page("vali-popovici-id107")], "at most three");
        assert!(pages("Cujb").is_empty() && pages("").is_empty() && pages("Ion Necunoscut").is_empty());
        assert_eq!(SLUGS.split_whitespace().count(), 269);
    }
}
