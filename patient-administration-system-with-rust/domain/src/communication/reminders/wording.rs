//! Default wording for the other languages: a first draft of each message, written by Claude, in the
//! formal register. **Every one needs review by a fluent speaker before any pilot.** Regional codes
//! (`pt-br`, `de-at`) use their language's one wording. The reply words stay `Y`, `N`, `R` and `HELP`,
//! the Latin letters the inbound parser reads in every language, so a patient can answer from any
//! keyboard. The variables are the same as the English and Welsh in the parent module.

/// Per language: reminder subject, reminder body, slot-offer subject, slot-offer body, second-reminder
/// body, final-reminder subject, final-reminder body, moved-appointment subject, moved-appointment body.
type Words = [&'static str; 9];

const TABLE: &[(&str, Words)] = &[
    (
        "zh",
        [
            r#"预约提醒"#,
            r#"{{ patient.name.given | default(value="") }}，您好，这是对您在{{ appointment.when }}的预约的提醒。无法前来？请立即告知我们，以便把这个时段让给其他人。回复 Y 确认，回复 N 取消，回复 R 更改。{% if reply_url %} 或点击: {{ reply_url }}{% endif %}"#,
            r#"有预约时段空出"#,
            r#"{{ patient.name.given | default(value="") }}，您好，{{ offer.when }}有一个预约时段空出。您曾要求我们通知您。如果您在接下来的 {{ offer.minutes }} 分钟内接受，它就归您：{{ offer_url }}"#,
            r#"{{ patient.name.given | default(value="") }}，您好，我们尚未收到您对{{ appointment.when }}预约的回复。回复 Y 确认，回复 N 取消，回复 R 更改。{% if reply_url %} 或点击: {{ reply_url }}{% endif %}"#,
            r#"明天的预约"#,
            r#"提醒：您的预约时间是{{ appointment.when }}。如需与我们联系，请回复 HELP。"#,
            r#"预约时间已更改"#,
            r#"{{ patient.name.given | default(value="") }}，您好，您的预约时间已更改。新的时间是{{ appointment.when }}。回复 Y 确认，回复 N 取消，回复 R 更改。{% if reply_url %} 或点击: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "hi",
        [
            r#"अपॉइंटमेंट की याद दिलाना"#,
            r#"नमस्ते {{ patient.name.given | default(value="") }}, यह {{ appointment.when }} को आपकी अपॉइंटमेंट की याद दिलाने के लिए है। क्या आप नहीं आ सकते? कृपया अभी हमें बताएं ताकि यह समय किसी और को मिल सके। पुष्टि के लिए Y, रद्द करने के लिए N या बदलने के लिए R भेजें।{% if reply_url %} या टैप करें: {{ reply_url }}{% endif %}"#,
            r#"एक अपॉइंटमेंट खाली हो गई है"#,
            r#"नमस्ते {{ patient.name.given | default(value="") }}, {{ offer.when }} की एक अपॉइंटमेंट खाली हो गई है। आपने सूचित किए जाने का अनुरोध किया था। यदि आप अगले {{ offer.minutes }} मिनट में इसे स्वीकार करते हैं तो यह आपकी है: {{ offer_url }}"#,
            r#"नमस्ते {{ patient.name.given | default(value="") }}, {{ appointment.when }} को आपकी अपॉइंटमेंट के बारे में हमें आपका उत्तर नहीं मिला है। पुष्टि के लिए Y, रद्द करने के लिए N या बदलने के लिए R भेजें।{% if reply_url %} या टैप करें: {{ reply_url }}{% endif %}"#,
            r#"कल की अपॉइंटमेंट"#,
            r#"याद दिलाना: आपकी अपॉइंटमेंट {{ appointment.when }} को है। यदि आपको हमसे बात करनी हो तो HELP भेजें।"#,
            r#"अपॉइंटमेंट का समय बदल गया है"#,
            r#"नमस्ते {{ patient.name.given | default(value="") }}, आपकी अपॉइंटमेंट का समय बदल गया है। अब यह {{ appointment.when }} को है। पुष्टि के लिए Y, रद्द करने के लिए N या बदलने के लिए R भेजें।{% if reply_url %} या टैप करें: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "ar",
        [
            r#"تذكير بالموعد"#,
            r#"مرحباً {{ patient.name.given | default(value="") }}، هذا تذكير بموعدكم في {{ appointment.when }}. هل يتعذّر عليكم الحضور؟ أخبرونا الآن ليتمكّن شخص آخر من الحصول على الموعد. أرسلوا Y للتأكيد أو N للإلغاء أو R للتغيير.{% if reply_url %} أو اضغطوا: {{ reply_url }}{% endif %}"#,
            r#"أصبح هناك موعد متاح"#,
            r#"مرحباً {{ patient.name.given | default(value="") }}، أصبح هناك موعد متاح في {{ offer.when }}. لقد طلبتم أن نُبلغكم. يكون الموعد لكم إذا قبلتموه خلال {{ offer.minutes }} دقيقة القادمة: {{ offer_url }}"#,
            r#"مرحباً {{ patient.name.given | default(value="") }}، لم نتلقَّ ردّاً منكم بشأن موعدكم في {{ appointment.when }}. أرسلوا Y للتأكيد أو N للإلغاء أو R للتغيير.{% if reply_url %} أو اضغطوا: {{ reply_url }}{% endif %}"#,
            r#"موعد الغد"#,
            r#"تذكير: موعدكم في {{ appointment.when }}. أرسلوا HELP إذا احتجتم إلى التحدث معنا."#,
            r#"تغيّر موعدكم"#,
            r#"مرحباً {{ patient.name.given | default(value="") }}، لقد تغيّر وقت موعدكم. أصبح الآن في {{ appointment.when }}. أرسلوا Y للتأكيد أو N للإلغاء أو R للتغيير.{% if reply_url %} أو اضغطوا: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "es",
        [
            r#"Recordatorio de cita"#,
            r#"Hola {{ patient.name.given | default(value="") }}, le recordamos su cita del {{ appointment.when }}. ¿No puede venir? Avísenos ahora para que otra persona pueda ocupar el hueco. Responda Y para confirmar, N para cancelar o R para cambiarla.{% if reply_url %} O pulse: {{ reply_url }}{% endif %}"#,
            r#"Ha quedado libre una cita"#,
            r#"Hola {{ patient.name.given | default(value="") }}, ha quedado libre una cita el {{ offer.when }}. Usted pidió que se le avisara. Es suya si la acepta en los próximos {{ offer.minutes }} minutos: {{ offer_url }}"#,
            r#"Hola {{ patient.name.given | default(value="") }}, no hemos recibido respuesta sobre su cita del {{ appointment.when }}. Responda Y para confirmar, N para cancelar o R para cambiarla.{% if reply_url %} O pulse: {{ reply_url }}{% endif %}"#,
            r#"Cita de mañana"#,
            r#"Recordatorio: su cita es el {{ appointment.when }}. Responda HELP si necesita hablar con nosotros."#,
            r#"Su cita ha cambiado de hora"#,
            r#"Hola {{ patient.name.given | default(value="") }}, la hora de su cita ha cambiado. Ahora es el {{ appointment.when }}. Responda Y para confirmar, N para cancelar o R para cambiarla.{% if reply_url %} O pulse: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "fr",
        [
            r#"Rappel de rendez-vous"#,
            r#"Bonjour {{ patient.name.given | default(value="") }}, nous vous rappelons votre rendez-vous du {{ appointment.when }}. Vous ne pouvez pas venir ? Prévenez-nous dès maintenant afin qu'une autre personne puisse prendre le créneau. Répondez Y pour confirmer, N pour annuler ou R pour le modifier.{% if reply_url %} Ou appuyez sur: {{ reply_url }}{% endif %}"#,
            r#"Un rendez-vous s'est libéré"#,
            r#"Bonjour {{ patient.name.given | default(value="") }}, un rendez-vous s'est libéré le {{ offer.when }}. Vous avez demandé à en être informé. Il est à vous si vous l'acceptez dans les {{ offer.minutes }} prochaines minutes : {{ offer_url }}"#,
            r#"Bonjour {{ patient.name.given | default(value="") }}, nous n'avons pas reçu de réponse concernant votre rendez-vous du {{ appointment.when }}. Répondez Y pour confirmer, N pour annuler ou R pour le modifier.{% if reply_url %} Ou appuyez sur: {{ reply_url }}{% endif %}"#,
            r#"Rendez-vous demain"#,
            r#"Rappel : votre rendez-vous a lieu le {{ appointment.when }}. Répondez HELP si vous avez besoin de nous parler."#,
            r#"Votre rendez-vous a été déplacé"#,
            r#"Bonjour {{ patient.name.given | default(value="") }}, l'horaire de votre rendez-vous a changé. Il a maintenant lieu le {{ appointment.when }}. Répondez Y pour confirmer, N pour annuler ou R pour le modifier.{% if reply_url %} Ou appuyez sur: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "ru",
        [
            r#"Напоминание о приёме"#,
            r#"Здравствуйте, {{ patient.name.given | default(value="") }}! Напоминаем о вашем приёме {{ appointment.when }}. Не можете прийти? Сообщите нам сейчас, чтобы это время могло достаться другому пациенту. Ответьте Y, чтобы подтвердить, N, чтобы отменить, или R, чтобы изменить.{% if reply_url %} Или нажмите: {{ reply_url }}{% endif %}"#,
            r#"Освободилось время для приёма"#,
            r#"Здравствуйте, {{ patient.name.given | default(value="") }}! Освободилось время для приёма {{ offer.when }}. Вы просили сообщить об этом. Оно ваше, если вы примете его в течение {{ offer.minutes }} мин: {{ offer_url }}"#,
            r#"Здравствуйте, {{ patient.name.given | default(value="") }}! Мы не получили ответа по поводу вашего приёма {{ appointment.when }}. Ответьте Y, чтобы подтвердить, N, чтобы отменить, или R, чтобы изменить.{% if reply_url %} Или нажмите: {{ reply_url }}{% endif %}"#,
            r#"Приём завтра"#,
            r#"Напоминание: ваш приём {{ appointment.when }}. Ответьте HELP, если вам нужно связаться с нами."#,
            r#"Время приёма изменилось"#,
            r#"Здравствуйте, {{ patient.name.given | default(value="") }}! Время вашего приёма изменилось. Теперь он состоится {{ appointment.when }}. Ответьте Y, чтобы подтвердить, N, чтобы отменить, или R, чтобы изменить.{% if reply_url %} Или нажмите: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "bn",
        [
            r#"অ্যাপয়েন্টমেন্টের অনুস্মারক"#,
            r#"নমস্কার {{ patient.name.given | default(value="") }}, এটি {{ appointment.when }} তারিখে আপনার অ্যাপয়েন্টমেন্টের অনুস্মারক। আসতে পারবেন না? অনুগ্রহ করে এখনই আমাদের জানান, যাতে অন্য কেউ সময়টি পেতে পারেন। নিশ্চিত করতে Y, বাতিল করতে N অথবা পরিবর্তন করতে R লিখে উত্তর দিন।{% if reply_url %} অথবা ট্যাপ করুন: {{ reply_url }}{% endif %}"#,
            r#"একটি অ্যাপয়েন্টমেন্ট খালি হয়েছে"#,
            r#"নমস্কার {{ patient.name.given | default(value="") }}, {{ offer.when }} তারিখের একটি অ্যাপয়েন্টমেন্ট খালি হয়েছে। আপনি জানাতে বলেছিলেন। আগামী {{ offer.minutes }} মিনিটের মধ্যে গ্রহণ করলে এটি আপনার: {{ offer_url }}"#,
            r#"নমস্কার {{ patient.name.given | default(value="") }}, {{ appointment.when }} তারিখে আপনার অ্যাপয়েন্টমেন্ট সম্পর্কে আমরা কোনো উত্তর পাইনি। নিশ্চিত করতে Y, বাতিল করতে N অথবা পরিবর্তন করতে R লিখে উত্তর দিন।{% if reply_url %} অথবা ট্যাপ করুন: {{ reply_url }}{% endif %}"#,
            r#"আগামীকালের অ্যাপয়েন্টমেন্ট"#,
            r#"অনুস্মারক: আপনার অ্যাপয়েন্টমেন্ট {{ appointment.when }} তারিখে। আমাদের সঙ্গে কথা বলতে চাইলে HELP লিখে উত্তর দিন।"#,
            r#"অ্যাপয়েন্টমেন্টের সময় পরিবর্তন হয়েছে"#,
            r#"নমস্কার {{ patient.name.given | default(value="") }}, আপনার অ্যাপয়েন্টমেন্টের সময় পরিবর্তন হয়েছে। এটি এখন {{ appointment.when }} তারিখে। নিশ্চিত করতে Y, বাতিল করতে N অথবা পরিবর্তন করতে R লিখে উত্তর দিন।{% if reply_url %} অথবা ট্যাপ করুন: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "id",
        [
            r#"Pengingat janji temu"#,
            r#"Halo {{ patient.name.given | default(value="") }}, ini adalah pengingat janji temu Anda pada {{ appointment.when }}. Tidak dapat hadir? Beri tahu kami sekarang agar orang lain dapat memakai jadwal tersebut. Balas Y untuk mengonfirmasi, N untuk membatalkan, atau R untuk mengubahnya.{% if reply_url %} Atau ketuk: {{ reply_url }}{% endif %}"#,
            r#"Sebuah janji temu tersedia"#,
            r#"Halo {{ patient.name.given | default(value="") }}, sebuah janji temu pada {{ offer.when }} kini tersedia. Anda meminta untuk diberi tahu. Janji temu ini menjadi milik Anda jika Anda mengambilnya dalam {{ offer.minutes }} menit berikutnya: {{ offer_url }}"#,
            r#"Halo {{ patient.name.given | default(value="") }}, kami belum menerima balasan mengenai janji temu Anda pada {{ appointment.when }}. Balas Y untuk mengonfirmasi, N untuk membatalkan, atau R untuk mengubahnya.{% if reply_url %} Atau ketuk: {{ reply_url }}{% endif %}"#,
            r#"Janji temu besok"#,
            r#"Pengingat: janji temu Anda pada {{ appointment.when }}. Balas HELP jika Anda perlu berbicara dengan kami."#,
            r#"Waktu janji temu berubah"#,
            r#"Halo {{ patient.name.given | default(value="") }}, waktu janji temu Anda telah berubah. Sekarang menjadi {{ appointment.when }}. Balas Y untuk mengonfirmasi, N untuk membatalkan, atau R untuk mengubahnya.{% if reply_url %} Atau ketuk: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "ja",
        [
            r#"ご予約のお知らせ"#,
            r#"{{ patient.name.given | default(value="") }}様、{{ appointment.when }}のご予約についてのお知らせです。ご来院できない場合は、他の方がご利用できるよう、今すぐご連絡ください。確認は Y、キャンセルは N、変更は R を返信してください。{% if reply_url %} またはこちらをタップ: {{ reply_url }}{% endif %}"#,
            r#"予約枠が空きました"#,
            r#"{{ patient.name.given | default(value="") }}様、{{ offer.when }}の予約枠が空きました。ご希望によりお知らせしています。今から{{ offer.minutes }}分以内にお受けいただければ、お取りできます：{{ offer_url }}"#,
            r#"{{ patient.name.given | default(value="") }}様、{{ appointment.when }}のご予約について、まだご返信をいただいておりません。確認は Y、キャンセルは N、変更は R を返信してください。{% if reply_url %} またはこちらをタップ: {{ reply_url }}{% endif %}"#,
            r#"明日のご予約"#,
            r#"お知らせ：ご予約は{{ appointment.when }}です。お問い合わせは HELP を返信してください。"#,
            r#"ご予約日時の変更"#,
            r#"{{ patient.name.given | default(value="") }}様、ご予約の日時が変更されました。新しい日時は{{ appointment.when }}です。確認は Y、キャンセルは N、変更は R を返信してください。{% if reply_url %} またはこちらをタップ: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "ko",
        [
            r#"진료 예약 알림"#,
            r#"{{ patient.name.given | default(value="") }}님, {{ appointment.when }} 예약을 알려 드립니다. 오실 수 없으신가요? 다른 분이 이용하실 수 있도록 지금 알려 주십시오. 확인은 Y, 취소는 N, 변경은 R로 회신해 주십시오.{% if reply_url %} 또는 누르기: {{ reply_url }}{% endif %}"#,
            r#"예약 가능한 시간이 생겼습니다"#,
            r#"{{ patient.name.given | default(value="") }}님, {{ offer.when }}에 예약 가능한 시간이 생겼습니다. 알려 달라고 요청하셨습니다. 앞으로 {{ offer.minutes }}분 이내에 수락하시면 예약됩니다: {{ offer_url }}"#,
            r#"{{ patient.name.given | default(value="") }}님, {{ appointment.when }} 예약에 대한 회신을 받지 못했습니다. 확인은 Y, 취소는 N, 변경은 R로 회신해 주십시오.{% if reply_url %} 또는 누르기: {{ reply_url }}{% endif %}"#,
            r#"내일 예약"#,
            r#"알림: 예약은 {{ appointment.when }}입니다. 문의가 필요하시면 HELP로 회신해 주십시오."#,
            r#"예약 시간 변경"#,
            r#"{{ patient.name.given | default(value="") }}님, 예약 시간이 변경되었습니다. 새 예약 시간은 {{ appointment.when }}입니다. 확인은 Y, 취소는 N, 변경은 R로 회신해 주십시오.{% if reply_url %} 또는 누르기: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "sw",
        [
            r#"Ukumbusho wa miadi"#,
            r#"Hujambo {{ patient.name.given | default(value="") }}, huu ni ukumbusho wa miadi yako tarehe {{ appointment.when }}. Huwezi kuja? Tafadhali tuambie sasa ili mtu mwingine apate nafasi hiyo. Jibu Y kuthibitisha, N kughairi au R kubadilisha.{% if reply_url %} Au bofya: {{ reply_url }}{% endif %}"#,
            r#"Miadi imepatikana"#,
            r#"Hujambo {{ patient.name.given | default(value="") }}, miadi imepatikana tarehe {{ offer.when }}. Uliomba kujulishwa. Ni yako ukiichukua ndani ya dakika {{ offer.minutes }} zijazo: {{ offer_url }}"#,
            r#"Hujambo {{ patient.name.given | default(value="") }}, hatujapata jibu kuhusu miadi yako tarehe {{ appointment.when }}. Jibu Y kuthibitisha, N kughairi au R kubadilisha.{% if reply_url %} Au bofya: {{ reply_url }}{% endif %}"#,
            r#"Miadi ya kesho"#,
            r#"Ukumbusho: miadi yako ni tarehe {{ appointment.when }}. Jibu HELP ikiwa unahitaji kuzungumza nasi."#,
            r#"Muda wa miadi umebadilika"#,
            r#"Hujambo {{ patient.name.given | default(value="") }}, muda wa miadi yako umebadilika. Sasa ni tarehe {{ appointment.when }}. Jibu Y kuthibitisha, N kughairi au R kubadilisha.{% if reply_url %} Au bofya: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "sv",
        [
            r#"Påminnelse om bokad tid"#,
            r#"Hej {{ patient.name.given | default(value="") }}, detta är en påminnelse om din bokade tid den {{ appointment.when }}. Kan du inte komma? Meddela oss nu så att någon annan kan få tiden. Svara Y för att bekräfta, N för att avboka eller R för att ändra.{% if reply_url %} Eller tryck: {{ reply_url }}{% endif %}"#,
            r#"En tid har blivit ledig"#,
            r#"Hej {{ patient.name.given | default(value="") }}, en tid har blivit ledig den {{ offer.when }}. Du bad om att få veta. Den är din om du tar den inom de närmaste {{ offer.minutes }} minuterna: {{ offer_url }}"#,
            r#"Hej {{ patient.name.given | default(value="") }}, vi har inte fått något svar om din bokade tid den {{ appointment.when }}. Svara Y för att bekräfta, N för att avboka eller R för att ändra.{% if reply_url %} Eller tryck: {{ reply_url }}{% endif %}"#,
            r#"Bokad tid i morgon"#,
            r#"Påminnelse: din bokade tid är den {{ appointment.when }}. Svara HELP om du behöver prata med oss."#,
            r#"Din tid har ändrats"#,
            r#"Hej {{ patient.name.given | default(value="") }}, din bokade tid har ändrats. Den nya tiden är den {{ appointment.when }}. Svara Y för att bekräfta, N för att avboka eller R för att ändra.{% if reply_url %} Eller tryck: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "nl",
        [
            r#"Herinnering aan afspraak"#,
            r#"Goedendag {{ patient.name.given | default(value="") }}, dit is een herinnering aan uw afspraak op {{ appointment.when }}. Kunt u niet komen? Laat het ons nu weten, zodat iemand anders de plek kan krijgen. Antwoord Y om te bevestigen, N om te annuleren of R om te wijzigen.{% if reply_url %} Of tik op: {{ reply_url }}{% endif %}"#,
            r#"Er is een afspraak vrijgekomen"#,
            r#"Goedendag {{ patient.name.given | default(value="") }}, er is een afspraak vrijgekomen op {{ offer.when }}. U had gevraagd om op de hoogte te worden gesteld. Hij is van u als u hem binnen {{ offer.minutes }} minuten accepteert: {{ offer_url }}"#,
            r#"Goedendag {{ patient.name.given | default(value="") }}, wij hebben geen antwoord ontvangen over uw afspraak op {{ appointment.when }}. Antwoord Y om te bevestigen, N om te annuleren of R om te wijzigen.{% if reply_url %} Of tik op: {{ reply_url }}{% endif %}"#,
            r#"Afspraak morgen"#,
            r#"Herinnering: uw afspraak is op {{ appointment.when }}. Antwoord HELP als u contact met ons wilt opnemen."#,
            r#"Uw afspraak is verplaatst"#,
            r#"Goedendag {{ patient.name.given | default(value="") }}, uw afspraak is verplaatst. De nieuwe afspraak is op {{ appointment.when }}. Antwoord Y om te bevestigen, N om te annuleren of R om te wijzigen.{% if reply_url %} Of tik op: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "vi",
        [
            r#"Nhắc lịch hẹn"#,
            r#"Xin chào {{ patient.name.given | default(value="") }}, đây là lời nhắc về lịch hẹn của quý vị vào {{ appointment.when }}. Quý vị không thể đến? Xin báo cho chúng tôi ngay để người khác có thể nhận suất này. Trả lời Y để xác nhận, N để hủy hoặc R để thay đổi.{% if reply_url %} Hoặc nhấn: {{ reply_url }}{% endif %}"#,
            r#"Có một lịch hẹn trống"#,
            r#"Xin chào {{ patient.name.given | default(value="") }}, có một lịch hẹn trống vào {{ offer.when }}. Quý vị đã yêu cầu được thông báo. Lịch hẹn thuộc về quý vị nếu quý vị nhận trong {{ offer.minutes }} phút tới: {{ offer_url }}"#,
            r#"Xin chào {{ patient.name.given | default(value="") }}, chúng tôi chưa nhận được phản hồi về lịch hẹn của quý vị vào {{ appointment.when }}. Trả lời Y để xác nhận, N để hủy hoặc R để thay đổi.{% if reply_url %} Hoặc nhấn: {{ reply_url }}{% endif %}"#,
            r#"Lịch hẹn ngày mai"#,
            r#"Nhắc nhở: lịch hẹn của quý vị vào {{ appointment.when }}. Trả lời HELP nếu quý vị cần nói chuyện với chúng tôi."#,
            r#"Lịch hẹn đã thay đổi"#,
            r#"Xin chào {{ patient.name.given | default(value="") }}, thời gian lịch hẹn của quý vị đã thay đổi. Lịch hẹn mới là vào {{ appointment.when }}. Trả lời Y để xác nhận, N để hủy hoặc R để thay đổi.{% if reply_url %} Hoặc nhấn: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "de",
        [
            r#"Terminerinnerung"#,
            r#"Guten Tag {{ patient.name.given | default(value="") }}, dies ist eine Erinnerung an Ihren Termin am {{ appointment.when }}. Sie können nicht kommen? Sagen Sie uns jetzt Bescheid, damit jemand anderes den Termin bekommen kann. Antworten Sie mit Y zum Bestätigen, N zum Absagen oder R zum Ändern.{% if reply_url %} Oder tippen Sie: {{ reply_url }}{% endif %}"#,
            r#"Ein Termin ist frei geworden"#,
            r#"Guten Tag {{ patient.name.given | default(value="") }}, am {{ offer.when }} ist ein Termin frei geworden. Sie wollten benachrichtigt werden. Er gehört Ihnen, wenn Sie ihn innerhalb der nächsten {{ offer.minutes }} Minuten annehmen: {{ offer_url }}"#,
            r#"Guten Tag {{ patient.name.given | default(value="") }}, wir haben noch keine Antwort zu Ihrem Termin am {{ appointment.when }} erhalten. Antworten Sie mit Y zum Bestätigen, N zum Absagen oder R zum Ändern.{% if reply_url %} Oder tippen Sie: {{ reply_url }}{% endif %}"#,
            r#"Termin morgen"#,
            r#"Erinnerung: Ihr Termin ist am {{ appointment.when }}. Antworten Sie mit HELP, wenn Sie mit uns sprechen möchten."#,
            r#"Ihr Termin wurde verschoben"#,
            r#"Guten Tag {{ patient.name.given | default(value="") }}, Ihr Termin wurde verschoben. Er ist jetzt am {{ appointment.when }}. Antworten Sie mit Y zum Bestätigen, N zum Absagen oder R zum Ändern.{% if reply_url %} Oder tippen Sie: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "pt",
        [
            r#"Lembrete de consulta"#,
            r#"Olá {{ patient.name.given | default(value="") }}, este é um lembrete da sua consulta em {{ appointment.when }}. Não pode comparecer? Avise-nos agora para que outra pessoa possa ficar com a vaga. Responda Y para confirmar, N para cancelar ou R para alterar.{% if reply_url %} Ou toque em: {{ reply_url }}{% endif %}"#,
            r#"Uma consulta ficou disponível"#,
            r#"Olá {{ patient.name.given | default(value="") }}, ficou disponível uma consulta em {{ offer.when }}. O senhor ou a senhora pediu para ser avisado. É sua se a aceitar nos próximos {{ offer.minutes }} minutos: {{ offer_url }}"#,
            r#"Olá {{ patient.name.given | default(value="") }}, não recebemos resposta sobre a sua consulta em {{ appointment.when }}. Responda Y para confirmar, N para cancelar ou R para alterar.{% if reply_url %} Ou toque em: {{ reply_url }}{% endif %}"#,
            r#"Consulta amanhã"#,
            r#"Lembrete: a sua consulta é em {{ appointment.when }}. Responda HELP se precisar de falar connosco."#,
            r#"A sua consulta mudou de horário"#,
            r#"Olá {{ patient.name.given | default(value="") }}, o horário da sua consulta mudou. Agora é em {{ appointment.when }}. Responda Y para confirmar, N para cancelar ou R para alterar.{% if reply_url %} Ou toque em: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "ur",
        [
            r#"ملاقات کی یاد دہانی"#,
            r#"السلام علیکم {{ patient.name.given | default(value="") }}، یہ {{ appointment.when }} کو آپ کی ملاقات کی یاد دہانی ہے۔ کیا آپ نہیں آ سکتے؟ براہِ کرم ہمیں ابھی بتائیں تاکہ یہ وقت کسی اور کو مل سکے۔ تصدیق کے لیے Y، منسوخی کے لیے N یا تبدیلی کے لیے R بھیجیں۔{% if reply_url %} یا ٹیپ کریں: {{ reply_url }}{% endif %}"#,
            r#"ایک ملاقات خالی ہو گئی ہے"#,
            r#"السلام علیکم {{ patient.name.given | default(value="") }}، {{ offer.when }} کی ایک ملاقات خالی ہو گئی ہے۔ آپ نے اطلاع دینے کا کہا تھا۔ اگر آپ اسے اگلے {{ offer.minutes }} منٹ میں قبول کر لیں تو یہ آپ کی ہے: {{ offer_url }}"#,
            r#"السلام علیکم {{ patient.name.given | default(value="") }}، {{ appointment.when }} کو آپ کی ملاقات کے بارے میں ہمیں آپ کا جواب نہیں ملا۔ تصدیق کے لیے Y، منسوخی کے لیے N یا تبدیلی کے لیے R بھیجیں۔{% if reply_url %} یا ٹیپ کریں: {{ reply_url }}{% endif %}"#,
            r#"کل کی ملاقات"#,
            r#"یاد دہانی: آپ کی ملاقات {{ appointment.when }} کو ہے۔ ہم سے بات کرنے کے لیے HELP بھیجیں۔"#,
            r#"ملاقات کا وقت بدل گیا ہے"#,
            r#"السلام علیکم {{ patient.name.given | default(value="") }}، آپ کی ملاقات کا وقت بدل گیا ہے۔ اب یہ {{ appointment.when }} کو ہے۔ تصدیق کے لیے Y، منسوخی کے لیے N یا تبدیلی کے لیے R بھیجیں۔{% if reply_url %} یا ٹیپ کریں: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "da",
        [
            r#"Påmindelse om aftale"#,
            r#"Goddag {{ patient.name.given | default(value="") }}, dette er en påmindelse om din aftale den {{ appointment.when }}. Kan du ikke komme? Giv os besked nu, så en anden kan få tiden. Svar Y for at bekræfte, N for at aflyse eller R for at ændre.{% if reply_url %} Eller tryk: {{ reply_url }}{% endif %}"#,
            r#"En tid er blevet ledig"#,
            r#"Goddag {{ patient.name.given | default(value="") }}, en tid er blevet ledig den {{ offer.when }}. Du bad om at få besked. Den er din, hvis du tager den inden for de næste {{ offer.minutes }} minutter: {{ offer_url }}"#,
            r#"Goddag {{ patient.name.given | default(value="") }}, vi har ikke fået svar om din aftale den {{ appointment.when }}. Svar Y for at bekræfte, N for at aflyse eller R for at ændre.{% if reply_url %} Eller tryk: {{ reply_url }}{% endif %}"#,
            r#"Aftale i morgen"#,
            r#"Påmindelse: din aftale er den {{ appointment.when }}. Svar HELP, hvis du har brug for at tale med os."#,
            r#"Din aftale er flyttet"#,
            r#"Goddag {{ patient.name.given | default(value="") }}, din aftale er flyttet. Den er nu den {{ appointment.when }}. Svar Y for at bekræfte, N for at aflyse eller R for at ændre.{% if reply_url %} Eller tryk: {{ reply_url }}{% endif %}"#,
        ],
    ),
    (
        "it",
        [
            r#"Promemoria dell'appuntamento"#,
            r#"Buongiorno {{ patient.name.given | default(value="") }}, questo è un promemoria del Suo appuntamento del {{ appointment.when }}. Non può venire? Ce lo comunichi subito, così qualcun altro potrà occupare il posto. Risponda Y per confermare, N per annullare o R per modificare.{% if reply_url %} Oppure tocchi: {{ reply_url }}{% endif %}"#,
            r#"Si è liberato un appuntamento"#,
            r#"Buongiorno {{ patient.name.given | default(value="") }}, si è liberato un appuntamento il {{ offer.when }}. Lei aveva chiesto di essere avvisato. È Suo se lo accetta entro i prossimi {{ offer.minutes }} minuti: {{ offer_url }}"#,
            r#"Buongiorno {{ patient.name.given | default(value="") }}, non abbiamo ricevuto risposta riguardo al Suo appuntamento del {{ appointment.when }}. Risponda Y per confermare, N per annullare o R per modificare.{% if reply_url %} Oppure tocchi: {{ reply_url }}{% endif %}"#,
            r#"Appuntamento domani"#,
            r#"Promemoria: il Suo appuntamento è il {{ appointment.when }}. Risponda HELP se ha bisogno di parlare con noi."#,
            r#"L'orario dell'appuntamento è cambiato"#,
            r#"Buongiorno {{ patient.name.given | default(value="") }}, l'orario del Suo appuntamento è cambiato. Ora è il {{ appointment.when }}. Risponda Y per confermare, N per annullare o R per modificare.{% if reply_url %} Oppure tocchi: {{ reply_url }}{% endif %}"#,
        ],
    ),
];

/// `(subject, body)` for a message name in a language (the lower-case primary code), or `None`.
pub(super) fn translated(name: &str, lang: &str) -> Option<(&'static str, &'static str)> {
    let w = TABLE.iter().find(|(l, _)| *l == lang)?.1;
    match name {
        super::REMINDER_TEMPLATE_NAME => Some((w[0], w[1])),
        "slot_offer" => Some((w[2], w[3])),
        "appointment_reminder_second" => Some((w[0], w[4])),
        "appointment_reminder_final" => Some((w[5], w[6])),
        super::MOVED_TEMPLATE_NAME => Some((w[7], w[8])),
        _ => None,
    }
}

/// The languages this module writes.
pub fn languages() -> impl Iterator<Item = &'static str> {
    TABLE.iter().map(|(l, _)| *l)
}
