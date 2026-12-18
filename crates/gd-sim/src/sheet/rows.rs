//! The sheet rows' names: the keys of the character window's value maps ([`Rows`]).

use anvil_platform::slice::SliceSort as _;

/// Declares [`Row`] with its `name` (the key the UI records spell) and the inverse `parse`.
macro_rules! rows {
    ($($variant:ident = $name:literal,)*) => {
        /// One row of the character window; the page II / III list rows are the `List*` ones (`list.<name>`).
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum Row {
            $($variant,)*
        }

        impl Row {
            /// The key the window's layout uses for the row.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Row::$variant => $name,)*
                }
            }

            /// The row a layout key names.
            pub fn parse(name: &str) -> Option<Row> {
                match name {
                    $($name => Some(Row::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

rows! {
    StrengthNumber = "StrengthNumber",
    DexterityNumber = "DexterityNumber",
    IntelligenceNumber = "IntelligenceNumber",
    LifeNumber = "LifeNumber",
    ManaNumber = "ManaNumber",
    OffensiveAbilityNumber = "OffensiveAbilityNumber",
    DefensiveAbilityNumber = "DefensiveAbilityNumber",
    CombinedArmorNumber = "CombinedArmorNumber",
    DPSNumber = "DPSNumber",
    FireResistanceNumber = "FireResistanceNumber",
    IceResistanceNumber = "IceResistanceNumber",
    LightningResistanceNumber = "LightningResistanceNumber",
    PoisonResistanceNumber = "PoisonResistanceNumber",
    PiercingResistanceNumber = "PiercingResistanceNumber",
    BleedingResistanceNumber = "BleedingResistanceNumber",
    LifeResistanceNumber = "LifeResistanceNumber",
    SpiritResistanceNumber = "SpiritResistanceNumber",
    StunResistanceNumber = "StunResistanceNumber",
    DisruptionResistanceNumber = "DisruptionResistanceNumber",
    ListAttacksPerSecond = "list.AttacksPerSecond",
    ListAttackSpeed = "list.AttackSpeed",
    ListCastSpeed = "list.CastSpeed",
    ListRunSpeed = "list.RunSpeed",
    ListHealIncrease = "list.HealIncrease",
    ListLifeRegen = "list.LifeRegen",
    ListManaRegen = "list.ManaRegen",
    ListEnergyAbsorp = "list.EnergyAbsorp",
    ListConstitution = "list.Constitution",
    ListBonusExpGained = "list.BonusExpGained",
    ListBonusLightRadius = "list.BonusLightRadius",
    ListCooldownReduction = "list.CooldownReduction",
    ListManaCostReduction = "list.ManaCostReduction",
    ListCritDmg = "list.CritDmg",
    ListPhysicalAbsDmg = "list.PhysicalAbsDmg",
    ListPhysicalPercentDmg = "list.PhysicalPercentDmg",
    ListPhysicalRet = "list.PhysicalRet",
    ListPhysicalPercentRet = "list.PhysicalPercentRet",
    ListPierceAbsDmg = "list.PierceAbsDmg",
    ListPiercePercentDmg = "list.PiercePercentDmg",
    ListPierceRet = "list.PierceRet",
    ListPiercePercentRet = "list.PiercePercentRet",
    ListBleedAbsDmg = "list.BleedAbsDmg",
    ListBleedPercentDmg = "list.BleedPercentDmg",
    ListBleedDuration = "list.BleedDuration",
    ListBleedRet = "list.BleedRet",
    ListBleedPercentRet = "list.BleedPercentRet",
    ListInternalTraumaAbsDmg = "list.InternalTraumaAbsDmg",
    ListInternalTraumaPercentDmg = "list.InternalTraumaPercentDmg",
    ListInternalTraumaDuration = "list.InternalTraumaDuration",
    ListInternalTraumaRet = "list.InternalTraumaRet",
    ListInternalTraumaPercentRet = "list.InternalTraumaPercentRet",
    ListFireAbsDmg = "list.FireAbsDmg",
    ListFirePercentDmg = "list.FirePercentDmg",
    ListFireRet = "list.FireRet",
    ListFirePercentRet = "list.FirePercentRet",
    ListColdAbsDmg = "list.ColdAbsDmg",
    ListColdPercentDmg = "list.ColdPercentDmg",
    ListColdRet = "list.ColdRet",
    ListColdPercentRet = "list.ColdPercentRet",
    ListLightningAbsDmg = "list.LightningAbsDmg",
    ListLightningPercentDmg = "list.LightningPercentDmg",
    ListLightningRet = "list.LightningRet",
    ListLightningPercentRet = "list.LightningPercentRet",
    ListAcidAbsDmg = "list.AcidAbsDmg",
    ListAcidPercentDmg = "list.AcidPercentDmg",
    ListAcidRet = "list.AcidRet",
    ListAcidPercentRet = "list.AcidPercentRet",
    ListVitalityAbsDmg = "list.VitalityAbsDmg",
    ListVitalityPercentDmg = "list.VitalityPercentDmg",
    ListVitalityRet = "list.VitalityRet",
    ListVitalityPercentRet = "list.VitalityPercentRet",
    ListAetherAbsDmg = "list.AetherAbsDmg",
    ListAetherPercentDmg = "list.AetherPercentDmg",
    ListAetherRet = "list.AetherRet",
    ListAetherPercentRet = "list.AetherPercentRet",
    ListChaosAbsDmg = "list.ChaosAbsDmg",
    ListChaosPercentDmg = "list.ChaosPercentDmg",
    ListChaosRet = "list.ChaosRet",
    ListChaosPercentRet = "list.ChaosPercentRet",
    ListBurnAbsDmg = "list.BurnAbsDmg",
    ListBurnPercentDmg = "list.BurnPercentDmg",
    ListBurnDuration = "list.BurnDuration",
    ListBurnRet = "list.BurnRet",
    ListBurnPercentRet = "list.BurnPercentRet",
    ListColdburnAbsDmg = "list.ColdburnAbsDmg",
    ListColdburnPercentDmg = "list.ColdburnPercentDmg",
    ListColdburnDuration = "list.ColdburnDuration",
    ListColdburnRet = "list.ColdburnRet",
    ListColdburnPercentRet = "list.ColdburnPercentRet",
    ListElectrocuteAbsDmg = "list.ElectrocuteAbsDmg",
    ListElectrocutePercentDmg = "list.ElectrocutePercentDmg",
    ListElectrocuteDuration = "list.ElectrocuteDuration",
    ListElectrocuteRet = "list.ElectrocuteRet",
    ListElectrocutePercentRet = "list.ElectrocutePercentRet",
    ListPoisonAbsDmg = "list.PoisonAbsDmg",
    ListPoisonPercentDmg = "list.PoisonPercentDmg",
    ListPoisonDuration = "list.PoisonDuration",
    ListPoisonRet = "list.PoisonRet",
    ListPoisonPercentRet = "list.PoisonPercentRet",
    ListVitalityDecayAbsDmg = "list.VitalityDecayAbsDmg",
    ListVitalityDecayPercentDmg = "list.VitalityDecayPercentDmg",
    ListVitalityDecayDuration = "list.VitalityDecayDuration",
    ListVitalityDecayRet = "list.VitalityDecayRet",
    ListVitalityDecayPercentRet = "list.VitalityDecayPercentRet",
    ListDamageToHealth = "list.DamageToHealth",
    ListPercentHealthDamage = "list.PercentHealthDamage",
    ListChanceToBlock = "list.ChanceToBlock",
    ListDamageBlocked = "list.DamageBlocked",
    ListBlockRecovery = "list.BlockRecovery",
    ListDodgeChance = "list.DodgeChance",
    ListProjDeflectChance = "list.ProjDeflectChance",
    ListStunResist = "list.StunResist",
    ListDisruptionResist = "list.DisruptionResist",
    ListLifeLeechResist = "list.LifeLeechResist",
    ListEnergyLeechResist = "list.EnergyLeechResist",
    ListTrapResist = "list.TrapResist",
    ListPetrifyResist = "list.PetrifyResist",
    ListFreezeResist = "list.FreezeResist",
    ListSlowResist = "list.SlowResist",
    ListReflectResist = "list.ReflectResist",
    ListBonusAllSkills = "list.BonusAllSkills",
    ListBonusSoldierSkills = "list.BonusSoldierSkills",
    ListBonusDemoSkills = "list.BonusDemoSkills",
    ListBonusOccuSkills = "list.BonusOccuSkills",
    ListBonusNightbladeSkills = "list.BonusNightbladeSkills",
    ListBonusArcanistSkills = "list.BonusArcanistSkills",
    ListBonusShamanSkills = "list.BonusShamanSkills",
    ListBonusInquisitorSkills = "list.BonusInquisitorSkills",
    ListBonusNecroSkills = "list.BonusNecroSkills",
    ListBonusOathkeeperSkills = "list.BonusOathkeeperSkills",
    ListBonusBerserkerSkills = "list.BonusBerserkerSkills",
    ListPetHealth = "list.PetHealth",
    ListPetDamage = "list.PetDamage",
    ListPetCritDamage = "list.PetCritDamage",
    ListPetAttackSpeed = "list.PetAttackSpeed",
    ListPetCastSpeed = "list.PetCastSpeed",
    ListPetRunSpeed = "list.PetRunSpeed",
    ListPetOA = "list.PetOA",
    ListPetDA = "list.PetDA",
    ListPetPhysicalResist = "list.PetPhysicalResist",
    ListPetFireResist = "list.PetFireResist",
    ListPetColdResist = "list.PetColdResist",
    ListPetLightningResist = "list.PetLightningResist",
    ListPetPoisonResist = "list.PetPoisonResist",
    ListPetPierceResist = "list.PetPierceResist",
    ListPetBleedResist = "list.PetBleedResist",
    ListPetVitalityResist = "list.PetVitalityResist",
    ListPetAetherResist = "list.PetAetherResist",
    ListPetChaosResist = "list.PetChaosResist",
    ListPetStunResist = "list.PetStunResist",
    ListPetTrapResist = "list.PetTrapResist",
    ListPetPetrifyResist = "list.PetPetrifyResist",
    ListPetFreezeResist = "list.PetFreezeResist",
    ListPetSleepResist = "list.PetSleepResist",
    ListPetSlowResist = "list.PetSlowResist",
    ListItemLevel = "list.ItemLevel",
    ListTotalPlaytime = "list.TotalPlaytime",
    ListMonstersKilled = "list.MonstersKilled",
    ListChampionsKilled = "list.ChampionsKilled",
    ListGreatestDamageDealt = "list.GreatestDamageDealt",
    ListGreatestDamageTaken = "list.GreatestDamageTaken",
    ListTotalDeaths = "list.TotalDeaths",
    ListGreatestMonsterName = "list.GreatestMonsterName",
    ListAvgDmg = "list.AvgDmg",
    ListSkillTag0 = "list.SkillTag0",
    ListSkillTag1 = "list.SkillTag1",
    ListSkillDmg0 = "list.SkillDmg0",
    ListSkillDmg1 = "list.SkillDmg1",
}

/// Row values in row order: the rows a page fills are a few dozen of the [`Row`]s.
#[derive(Clone, PartialEq)]
pub struct Rows<V>(anvil_platform::vec::Vec<(Row, V)>);

impl<V> Default for Rows<V> {
    fn default() -> Self {
        Self(anvil_platform::vec::Vec::new())
    }
}

impl<V> Rows<V> {
    pub fn get(&self, row: Row) -> Option<&V> {
        self.0
            .search_by_key(&row, |e| e.0)
            .ok()
            .map(|i| &self.0[i].1)
    }

    /// [`Self::get`] of the row a layout key names; `None` for a key no row has.
    pub fn get_named(&self, name: &str) -> Option<&V> {
        self.get(Row::parse(name)?)
    }

    pub fn get_mut(&mut self, row: Row) -> Option<&mut V> {
        let i = self.0.search_by_key(&row, |e| e.0).ok()?;
        Some(&mut self.0[i].1)
    }

    pub fn contains(&self, row: Row) -> bool {
        self.get(row).is_some()
    }

    pub fn insert(&mut self, row: Row, v: V) {
        match self.0.search_by_key(&row, |e| e.0) {
            Ok(i) => self.0[i].1 = v,
            Err(i) => self.0.insert(i, (row, v)),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (Row, &V)> {
        self.0.iter().map(|(r, v)| (*r, v))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Keeps the rows `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(Row, &mut V) -> bool) {
        self.0.retain_mut(|(r, v)| keep(*r, v));
    }
}

impl<V> Extend<(Row, V)> for Rows<V> {
    fn extend<I: IntoIterator<Item = (Row, V)>>(&mut self, rows: I) {
        for (r, v) in rows {
            self.insert(r, v);
        }
    }
}

impl<V> IntoIterator for Rows<V> {
    type Item = (Row, V);
    type IntoIter = anvil_platform::vec::IntoIter<(Row, V)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}
